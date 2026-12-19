import { createEffect, createSignal, For, on, onCleanup, onMount, Show, type JSX } from "solid-js"
import { browserAuditionEngine, classifyAuditionError, createAudition, cueLevels, localVoices, renderCue, type AuditionEngine, type AuditionRequest, type AuditionState, type CueMoment } from "../voice-audition"
import { cloudPreviewEngine, openPcmOutput } from "../voice-preview"
import { useRemote } from "../context"
import { clampVoicePreferences, cloudPreviewDisclosureKey, SESSIONLESS_PREVIEW_ID, voiceBusy, chooseVoicePreferences, voicePreviewRoute, voiceSessionlessPreviewRoute, setVoiceSessionlessPreviewRoute, cues, defaultVoicePreferences, locales, personas, sampleLine, setVoiceSettingsOpen, voiceConnection, voiceGate, voicePreferences, voiceReadiness, voiceRoute, voiceSummaries, voiceSettingsOpen, voiceSources, type VoiceConnection, type VoicePreferences, type VoicePreviewRoute, type VoiceReadiness } from "../voice-preference"
import "./voice-audio-settings.css"

type Tab = "voice" | "persona" | "sounds"
type Row = { readonly id: string; readonly label: string; readonly detail: string }

export function parseScreenEvent(detail: unknown): number | undefined {
  const value = typeof detail === "number"
    ? detail
    : (typeof detail === "object" && detail !== null ? Reflect.get(detail, "screen") : undefined)
  if (typeof value !== "number" || !Number.isInteger(value) || value < 1 || value > 135) return undefined
  return value
}

export function resolveVoiceScreen(screen: number): { readonly tab: Tab; readonly provider?: "geminiLive" | "openaiRealtime" } | undefined {
  if (screen === 28) return { tab: "voice", provider: "geminiLive" }
  if (screen === 29) return { tab: "voice", provider: "openaiRealtime" }
  if (screen === 30) return { tab: "persona" }
  if (screen === 46) return { tab: "voice" }
  return undefined
}

const formatTime = (seconds: number) => {
  const safe = Number.isFinite(seconds) && seconds > 0 ? Math.floor(seconds) : 0
  return `${Math.floor(safe / 60)}:${String(safe % 60).padStart(2, "0")}`
}

const bars = 96
const moments: readonly { readonly id: CueMoment; readonly label: string; readonly caption: string }[] = [
  { id: "listen", label: "Listen", caption: "Listening starts." },
  { id: "pause", label: "Pause", caption: "Live Control pauses." },
  { id: "done", label: "Done", caption: "The task finishes." },
]

function Glyph(props: { readonly name: "wave" | "play" | "stop" | "mute" | "check" | "close" | "chevron" | "persona" | "bell"; readonly class?: string }) {
  const shapes: Record<typeof props.name, JSX.Element> = {
    wave: <path d="M2 10v4m5-9v14m5-17v20m5-15v10m5-7v4" />,
    play: <path fill="currentColor" stroke="none" d="M6 4.5q0-2 2-1l12 7.5q1.45 1 0 2L8 20.5q-2 1-2-1Z" />,
    stop: <rect width="14" height="14" rx="3" x="5" y="5" fill="currentColor" stroke="none" />,
    mute: <path d="M3 9h4l5-4v14l-5-4H3zM16 10l5 5m0-5-5 5" />,
    check: <path d="m4 12 5 5L20 6" stroke-width="2.4" />,
    close: <path d="M5 5l14 14M5 19 19 5" />,
    chevron: <path d="m9 5 7 7-7 7" />,
    persona: <path d="M4 4h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H10l-5 4v-4H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2ZM7 9h10M7 13h6" />,
    bell: <path d="M5 10a7 7 0 0 1 14 0c0 5 2 5 2 7H3c0-2 2-2 2-7Zm4 10q3 3 6 0" />,
  }
  return <svg class={`voice-lab__icon ${props.class ?? ""}`} viewBox="0 0 24 24" aria-hidden="true">{shapes[props.name]}</svg>
}

const providerNames = { geminiLive: "Gemini Live", openaiRealtime: "OpenAI Realtime" } as const
const providerCompanies = { geminiLive: "Google", openaiRealtime: "OpenAI" } as const

export function cloudPreviewDisclosure(provider: "geminiLive" | "openaiRealtime", profile?: string) {
  const account = profile ? ` (API key profile “${profile}”)` : ""
  return `Hearing a ${providerNames[provider]} voice sends only this sample line to ${providerCompanies[provider]} on your account${account} and may be billed. No Session content, screen or microphone is sent.`
}

export function cloudPreviewIssue(requestRoute: "geminiLive" | "openaiRealtime", readiness: VoiceReadiness | undefined): string | undefined {
  const issue = voiceGate(readiness)
  if (issue) return issue
  if (readiness?.choice && readiness.choice !== requestRoute) {
    return `This machine is configured for ${providerNames[readiness.choice]}. Switch voice.provider in ycoding.json to preview ${providerNames[requestRoute]}.`
  }
  return undefined
}

export const createVoicePreviewEngine = (getReadiness: () => VoiceReadiness | undefined = voiceReadiness) => browserAuditionEngine((request, events) => {
  const route = voicePreviewRoute() ?? voiceSessionlessPreviewRoute()
  if (!route) throw new Error(`${providerNames[request.route]} previews need a connected machine with voice enabled. Connect to a machine, or choose On this device.`)
  const issue = cloudPreviewIssue(request.route, getReadiness())
  if (issue) throw new Error(issue)
  return cloudPreviewEngine(route, openPcmOutput)(request, events)
})

const previewEngine = createVoicePreviewEngine

export type PendingCloudDisclosure = {
  readonly key: string
  readonly request: AuditionRequest
  readonly disclosureKey: string
  readonly provider: "geminiLive" | "openaiRealtime"
  readonly profile?: string
}

const currentVoiceID = (preferences: VoicePreferences) =>
  preferences.source === "device" ? preferences.voices.device : preferences.voices[preferences.source]

export function buildSpeechRequest(
  preferences: VoicePreferences,
  key: string,
  readiness: VoiceReadiness | undefined,
  overrides?: {
    readonly voice?: string
    readonly persona?: VoicePreferences["persona"]
  },
): AuditionRequest {
  const activeRoute = voiceRoute(preferences.source)
  const persona = overrides?.persona ?? preferences.persona
  const voice = overrides?.voice ?? currentVoiceID(preferences)
  const locale = locales.find((item) => item.id === preferences.locale)!.tag
  const profile = preferences.source !== "device" && !cloudPreviewIssue(preferences.source, readiness)
    ? readiness?.profile
    : undefined
  return {
    key,
    route: preferences.source,
    text: sampleLine(persona, preferences.locale),
    voice,
    persona,
    locale,
    speed: activeRoute.speed ? preferences.speed : 100,
    ...(profile ? { profile } : {}),
  }
}

export function buildCueRequest(
  preferences: VoicePreferences,
  key: string,
  overrides?: {
    readonly cue?: VoicePreferences["cue"]
    readonly moment?: CueMoment
  },
): AuditionRequest | undefined {
  const cue = overrides?.cue ?? preferences.cue
  if (cue === "off") return undefined
  return { key, route: "cue", cue, moment: overrides?.moment ?? "listen" }
}

export function canAutoPlaySavedVoice(
  saved: VoicePreferences,
  readiness: VoiceReadiness | undefined,
  connection: VoiceConnection | undefined,
  allowedDisclosures: readonly string[],
  activeRoute: VoicePreviewRoute | undefined,
): boolean {
  if (voiceBusy()) return false
  if (saved.source === "device") return true
  if (cloudPreviewIssue(saved.source, readiness)) return false
  if (!connection || !activeRoute) return false
  const key = cloudPreviewDisclosureKey(connection.key, saved.source, readiness?.profile)
  return key !== undefined && allowedDisclosures.includes(key)
}

export function createVoicePreviewController(options: {
  readonly draft: () => VoicePreferences
  readonly readiness: () => VoiceReadiness | undefined
  readonly moment: () => CueMoment
  readonly isCueMode: () => boolean
  readonly onCueMode?: (cue: boolean) => void
  readonly engine?: AuditionEngine
  readonly now?: () => number
}) {
  const now = options.now ?? Date.now
  const [audition, setAudition] = createSignal<AuditionState>({ kind: "idle" })
  const [lastRequest, setLastRequest] = createSignal<AuditionRequest | undefined>()
  const [levels, setLevels] = createSignal<readonly number[] | undefined>()
  const [measuredKey, setMeasuredKey] = createSignal("")
  const [allowedDisclosures, setAllowedDisclosures] = createSignal<readonly string[]>([])
  const [pendingDisclosure, setPendingDisclosure] = createSignal<PendingCloudDisclosure | undefined>()
  let cueRenderGeneration = 0

  const player = createAudition(options.engine ?? previewEngine(options.readiness), setAudition, (pcm) => {
    const peaks: number[] = []
    for (let offset = 0; offset < pcm.length; offset += 240) {
      const peak = pcm.subarray(offset, offset + 240).reduce((value, sample) => Math.max(value, Math.abs(sample)), 0)
      peaks.push(Math.sqrt(peak))
    }
    setLevels((previous) => [...(previous ?? []), ...peaks].slice(-bars))
  })

  const cloudProfile = (source: VoicePreferences["source"]) => {
    if (source === "device") return undefined
    const readiness = options.readiness()
    if (readiness?.choice && readiness.choice !== source) return undefined
    return readiness?.profile
  }
  const disclosureKey = () => {
    const source = options.draft().source
    return source === "device" ? undefined : cloudPreviewDisclosureKey(voiceConnection()?.key, source, cloudProfile(source))
  }
  const playingKey = () => {
    const state = audition()
    return state.kind === "playing" || state.kind === "loading" ? state.key : undefined
  }
  const canRetry = () => {
    const failed = lastRequest()
    if (!failed) return false
    if (failed.route === "cue" || failed.route === "device") return true
    return cloudPreviewIssue(failed.route, options.readiness()) === undefined
  }
  const cancel = () => {
    cueRenderGeneration++
    player.stop()
    setPendingDisclosure(undefined)
  }
  const resetVisuals = () => {
    cueRenderGeneration++
    setLevels(undefined)
    setMeasuredKey("")
    setPendingDisclosure(undefined)
  }
  const listen = (key: string, override?: AuditionRequest) => {
    const request = override ?? (options.isCueMode()
      ? buildCueRequest(options.draft(), key, { moment: options.moment() })
      : buildSpeechRequest(options.draft(), key, options.readiness()))
    if (!request) return
    if (request.route !== "cue") options.onCueMode?.(false)
    if (request.route !== "cue" && request.route !== "device") {
      const issue = cloudPreviewIssue(request.route, options.readiness())
      if (issue) {
        setPendingDisclosure(undefined)
        setAudition({ kind: "error", key, message: issue })
        return
      }
    }
    if (voiceBusy()) {
      setPendingDisclosure(undefined)
      setAudition({ kind: "error", key, message: "End voice chat to play samples. Saved choices apply to the next call." })
      return
    }
    if (request.route !== "cue" && request.route !== "device") {
      const activeRoute = voicePreviewRoute() ?? voiceSessionlessPreviewRoute()
      if (!activeRoute) {
        setPendingDisclosure(undefined)
        setAudition({ kind: "error", key, message: `${providerNames[request.route]} previews need a connected machine with voice enabled. Connect to a machine, or choose On this device.` })
        return
      }
      const currentKey = cloudPreviewDisclosureKey(voiceConnection()?.key, request.route, request.profile)
      if (!currentKey) {
        setPendingDisclosure(undefined)
        setAudition({ kind: "error", key, message: `${providerNames[request.route]} previews need a connected machine with voice enabled. Connect to a machine, or choose On this device.` })
        return
      }
      if (!allowedDisclosures().includes(currentKey)) {
        cueRenderGeneration++
        player.stop()
        setAudition({ kind: "idle" })
        setPendingDisclosure({ key, request, disclosureKey: currentKey, provider: request.route, ...(request.profile ? { profile: request.profile } : {}) })
        return
      }
    }
    setPendingDisclosure(undefined)
    setLastRequest(request)
    setMeasuredKey(key)
    options.onCueMode?.(request.route === "cue")
    if (request.route !== "cue") setLevels(undefined)
    player.play(request)
  }
  const allowCloudPreview = () => {
    const pending = pendingDisclosure()
    if (!pending || voiceBusy() || cloudPreviewIssue(pending.provider, options.readiness()) !== undefined) {
      setPendingDisclosure(undefined)
      return
    }
    const currentKey = cloudPreviewDisclosureKey(voiceConnection()?.key, pending.provider, cloudProfile(pending.provider))
    if (!currentKey || pending.disclosureKey !== currentKey) {
      setPendingDisclosure(undefined)
      return
    }
    setAllowedDisclosures((current) => current.includes(pending.disclosureKey) ? current : [...current, pending.disclosureKey])
    setPendingDisclosure(undefined)
    listen(pending.key, pending.request)
  }
  const retry = () => {
    const failed = lastRequest()
    if (!failed) return
    cancel()
    listen(failed.key, failed)
  }
  const previewRow = (key: string, request?: AuditionRequest) => {
    const again = playingKey() === key
    cancel()
    if (!again) listen(key, request)
  }
  const previewVoiceRow = (rowID: string) => {
    const current = options.draft()
    const key = `voice:${current.source}:${rowID}`
    previewRow(key, buildSpeechRequest(current, key, options.readiness(), { voice: rowID }))
  }
  const previewPersonaRow = (personaID: VoicePreferences["persona"]) => {
    const current = options.draft()
    const key = `persona:${personaID}:${current.source}:${currentVoiceID(current)}`
    previewRow(key, buildSpeechRequest(current, key, options.readiness(), { persona: personaID }))
  }
  const previewCueRow = (cueID: VoicePreferences["cue"], momentOverride?: CueMoment) => {
    const current = options.draft()
    const selectedMoment = momentOverride ?? options.moment()
    const key = `cue:${cueID}:${selectedMoment}`
    const request = buildCueRequest(current, key, { cue: cueID, moment: selectedMoment })
    if (!request) {
      cancel()
      return
    }
    previewRow(key, request)
  }
  const loadCueLevels = (cue: VoicePreferences["cue"], selectedMoment: CueMoment, isStillActive: () => boolean) => {
    cueRenderGeneration++
    const generation = cueRenderGeneration
    setLevels(undefined)
    if (cue === "off" || typeof OfflineAudioContext === "undefined") return
    void renderCue(cue, selectedMoment).then((buffer) => {
      if (generation === cueRenderGeneration && isStillActive()) {
        setLevels(cueLevels(buffer, bars))
      }
    }, () => undefined)
  }
  const save = (persist: (saved: VoicePreferences) => boolean, autoPlay: boolean, keyPrefix = "save") => {
    cancel()
    const saved = clampVoicePreferences(options.draft(), options.readiness())
    const persisted = persist(saved)
    const allowedCloud = canAutoPlaySavedVoice(
      saved,
      options.readiness(),
      voiceConnection(),
      allowedDisclosures(),
      voicePreviewRoute() ?? voiceSessionlessPreviewRoute(),
    )
    if (!autoPlay || voiceBusy() || (saved.source !== "device" && !allowedCloud)) {
      return { saved, persisted, allowedCloud, played: false, key: undefined as string | undefined }
    }
    const saveKey = `${keyPrefix}:${now()}`
    listen(saveKey, buildSpeechRequest(saved, saveKey, options.readiness()))
    return { saved, persisted, allowedCloud, played: true, key: saveKey }
  }

  createEffect(on([voicePreviewRoute, voiceSessionlessPreviewRoute, voiceBusy], () => cancel(), { defer: true }))
  createEffect(on(disclosureKey, () => setPendingDisclosure(undefined), { defer: true }))
  onCleanup(cancel)

  return {
    audition,
    lastRequest,
    levels,
    measuredKey,
    allowedDisclosures,
    pendingDisclosure,
    playingKey,
    disclosureKey,
    canRetry,
    cancel,
    resetVisuals,
    listen,
    allowCloudPreview,
    retry,
    previewRow,
    previewVoiceRow,
    previewPersonaRow,
    previewCueRow,
    loadCueLevels,
    save,
  }
}

export function VoiceAudioPanel(props: { readonly initial?: VoicePreferences; readonly initialTab?: Tab; readonly readiness?: VoiceReadiness; readonly onClose: () => void; readonly onSaved: (saved: VoicePreferences, persisted: boolean, cloudPreviewAllowed?: boolean) => void }): JSX.Element {
  const serverReadiness = () => props.readiness ?? voiceReadiness()
  const [draft, setDraft] = createSignal<VoicePreferences>(clampVoicePreferences(props.initial ?? voicePreferences(), serverReadiness()))
  const [tab, setTab] = createSignal<Tab>(props.initialTab ?? "voice")
  const [moment, setMoment] = createSignal<CueMoment>("listen")
  const [deviceVoices, setDeviceVoices] = createSignal<readonly SpeechSynthesisVoice[]>([])
  const preview = createVoicePreviewController({
    draft,
    readiness: serverReadiness,
    moment,
    isCueMode: () => tab() === "sounds",
  })
  const audition = preview.audition
  const levels = preview.levels
  const measuredKey = preview.measuredKey
  const pendingDisclosure = preview.pendingDisclosure
  const playingKey = preview.playingKey
  createEffect(() => {
    const current = serverReadiness()
    if (!current?.choice) return
    setDraft((previous) => {
      const clamped = clampVoicePreferences(previous, current)
      if (clamped !== previous) {
        preview.cancel()
        preview.resetVisuals()
      }
      return clamped
    })
  })
  const update = (change: Partial<VoicePreferences>) => {
    preview.resetVisuals()
    setDraft((current) => ({ ...current, ...change }))
  }
  const route = () => voiceRoute(draft().source)
  const cloud = () => draft().source !== "device"
  const availableSources = () => {
    const allowed = serverReadiness()?.choice
    return allowed ? voiceSources.filter((source) => source.id === "device" || source.id === allowed) : voiceSources
  }
  const setupIssue = () => {
    const source = cloudSource()
    return source ? cloudPreviewIssue(source, serverReadiness()) : undefined
  }
  const cloudBlocked = () => tab() !== "sounds" && cloud() && setupIssue() !== undefined
  const voiceID = () => currentVoiceID(draft())
  const localeTag = () => locales.find((locale) => locale.id === draft().locale)!.tag
  const deviceVoice = () => deviceVoices().find((voice) => voice.voiceURI === draft().voices.device)
  const voiceName = () => draft().source === "device" ? deviceVoice()?.name ?? "Choose a voice" : voiceID()
  const personaLabel = () => personas.find((persona) => persona.id === draft().persona)!.label
  const cueLabel = () => cues.find((cue) => cue.id === draft().cue)!.label
  const speaks = () => draft().source !== "device" || deviceVoice() !== undefined
  const refreshDevices = () => {
    const available = localVoices(localeTag())
    setDeviceVoices(available)
    if (draft().source === "device" && !available.some((voice) => voice.voiceURI === draft().voices.device) && available[0]) update({ voices: { ...draft().voices, device: available[0].voiceURI } })
  }
  const cloudSource = () => { const source = draft().source; return source === "device" ? undefined : source }
  const profile = () => {
    const source = cloudSource()
    if (!source) return undefined
    const readiness = serverReadiness()
    if (readiness?.choice && readiness.choice !== source) return undefined
    return readiness?.profile
  }
  const selectRow = (change: Partial<VoicePreferences>) => {
    preview.cancel()
    update(change)
  }
  const switchTab = (next: Tab) => { preview.cancel(); preview.resetVisuals(); setTab(next); setMoment("listen") }
  const close = () => { preview.cancel(); props.onClose() }
  const save = () => {
    if (!speaks()) return
    const result = preview.save(chooseVoicePreferences, false)
    props.onSaved(result.saved, result.persisted, result.allowedCloud)
  }
  createEffect(() => {
    if (tab() !== "sounds") return
    const cue = draft().cue
    const selected = moment()
    preview.loadCueLevels(cue, selected, () => tab() === "sounds" && draft().cue === cue && moment() === selected)
  })
  createEffect(() => {
    if (tab() !== "voice") return
    const selected = voiceID()
    const index = voiceRows().findIndex((row) => row.id === selected)
    queueMicrotask(() => {
      const list = document.querySelector(".voice-lab__voices")
      const row = list?.children.item(index)
      if (!list || !row) return
      const box = row.getBoundingClientRect()
      if (box.top < list.getBoundingClientRect().top || box.bottom > list.getBoundingClientRect().bottom) {
        list.scrollTop += box.top - list.getBoundingClientRect().top - (list.clientHeight - box.height) / 2
      }
    })
  })
  onMount(() => {
    refreshDevices()
    globalThis.speechSynthesis?.addEventListener("voiceschanged", refreshDevices)
    onCleanup(() => globalThis.speechSynthesis?.removeEventListener("voiceschanged", refreshDevices))
  })
  onCleanup(() => preview.cancel())
  const stateKey = () => { const state = audition(); return state.kind === "idle" ? status() : state.kind }
  const progress = () => { const state = audition(); return state.kind === "playing" ? state.progress : 0 }
  const totalSeconds = () => { const state = audition(); return state.kind === "playing" && state.duration > 0 ? state.duration : 3 }
  const elapsedSeconds = () => { const state = audition(); return state.kind === "playing" ? state.progress * totalSeconds() : 0 }
  const errorKind = () => { const message = error(); return message ? classifyAuditionError(message) : undefined }
  const errorBadge = () => {
    const kind = errorKind()
    if (kind === "busy") return "Service busy"
    if (kind === "profile") return "Profile error"
    if (kind === "output") return "Audio output blocked"
    return "Preview unavailable"
  }
  const status = () => {
    const state = audition()
    if (state.kind === "loading") return "Starting…"
    if (state.kind === "playing") return state.duration > 0 ? `${Math.ceil(state.duration * (1 - state.progress))}s left` : "Playing"
    if (tab() === "sounds" && draft().cue === "off") return "Muted"
    if (state.kind === "error") return "Preview stopped"
    if (!speaks()) return "No voice"
    return "Ready"
  }
  const caption = () => tab() === "sounds" ? draft().cue === "off" ? "Only spoken replies will play." : moments.find((item) => item.id === moment())!.caption : sampleLine(draft().persona, draft().locale)
  const heading = () => tab() === "sounds" ? `${cueLabel()}${draft().cue === "off" ? "" : ` · ${moments.find((item) => item.id === moment())!.label}`}` : `${voiceName()} · ${personaLabel()}`
  const heroKey = () => tab() === "sounds" ? `cue:${draft().cue}:${moment()}` : `hero:${draft().source}:${voiceID()}:${draft().persona}`
  const voiceRows = (): readonly Row[] => draft().source === "device"
    ? deviceVoices().map((voice) => ({ id: voice.voiceURI, label: voice.name, detail: `${voice.lang} · On this device` }))
    : route().voices.map((voice) => ({ id: voice.id, label: voice.id, detail: voice.description }))
  const error = () => { const state = audition(); return (cloudBlocked() ? setupIssue() : undefined) ?? (state.kind === "error" ? state.message : "") }
  const note = () => {
    if (draft().source === "device") return `${deviceVoices().length === 0 ? "No local voices for this language are available in this browser. Choose another language or a provider voice. " : ""}Device samples play in this browser only and open no microphone, provider, Session or tool. Session voice chat is local only and will not start.`
    const provider = route().label
    const machine = voiceConnection()?.machine ?? "the connected machine"
    return `Voices play from ${machine} through your ${provider} account${profile() ? ` (API key profile “${profile()}”)` : ""}, which may charge for audio.`
  }
  const choiceRow = (row: Row, selected: boolean, key: string, change: Partial<VoicePreferences>, onPreview: () => void, muted = false) => (
    <div class="voice-lab__choice" data-selected={String(selected)}>
      <button type="button" class="voice-lab__disc" aria-label={playingKey() === key ? `Stop preview of ${row.label}` : `Preview ${row.label}`} disabled={muted} onClick={onPreview}><Glyph name={muted ? "mute" : playingKey() === key ? "stop" : "play"} /></button>
      <button type="button" class="voice-lab__select" aria-label={`Use ${row.label}`} aria-pressed={selected} onClick={() => selectRow(change)}>
        <span class="voice-lab__labels"><strong>{row.label}</strong><small>{row.detail}</small></span>
        <Show when={tab() === "voice"}>
          <span class="voice-lab__mini" aria-hidden="true"><For each={Array.from({ length: 20 }, (_, i) => i)}>{(i) => <i style={{ height: `${2 + 17 * (key === measuredKey() ? levels()?.[Math.floor(i * (levels()?.length ?? 0) / 20)] ?? 0 : 0)}px` }} />}</For></span>
        </Show>
        <span class="voice-lab__radio" aria-hidden="true" />
        <Glyph name="check" class="voice-lab__selected" />
      </button>
    </div>
  )
  return (
    <div class="voice-lab__frame" data-tab={tab()} onKeyDown={(event) => { if (event.key === "Escape") { event.preventDefault(); close() } }}>
      <div class="voice-lab__scroll">
      <header class="voice-lab__head">
        <h1 id="voice-lab-title"><small>Settings</small><Glyph name="chevron" class="voice-lab__crumb" /><Glyph name="wave" />Voice &amp; audio</h1>
        <button type="button" class="voice-lab__close" aria-label="Close without saving" title="Close without saving" onClick={close}><Glyph name="close" /></button>
      </header>
      <div class="voice-lab__preview">
        <section class="voice-lab__hero" aria-label="Voice preview">
          <button type="button" class="voice-lab__listen" autofocus aria-label={playingKey() ? "Stop preview" : "Play sample"} title={playingKey() ? "Stop preview" : cloudBlocked() ? setupIssue() : "Play sample"} data-tooltip={cloudBlocked() ? setupIssue() : undefined} aria-disabled={tab() !== "sounds" && cloudBlocked() ? "true" : undefined} disabled={tab() === "sounds" ? draft().cue === "off" : !speaks()} onClick={() => playingKey() ? preview.cancel() : preview.listen(heroKey())}><Glyph name={playingKey() ? "stop" : "play"} /></button>
          <div class="voice-lab__copy">
            <div class="voice-lab__rowhead"><strong class="voice-lab__name">{heading()}</strong><For each={[stateKey()]}>{() => <span class="voice-lab__state" role="status">{status()}</span>}</For></div>
            <div class="voice-lab__wave">
              <div class="voice-lab__bars" aria-hidden="true" data-measured={levels() ? "true" : "false"} data-loading={audition().kind === "loading" ? "true" : "false"}>
                <For each={Array.from({ length: bars }, (_, index) => index)}>{(index) => <b classList={{ past: index / bars < progress() }} style={{ "--i": index % 7, height: `${8 + (levels()?.[index] ?? 0) * 88}%`, background: `hsl(${329 - index * 1.44} 89% 80%)` }} />}</For>
              </div>
              <span class="voice-lab__playhead" style={{ left: `${progress() * 100}%` }} aria-hidden="true" />
            </div>
            <div class="voice-lab__times" aria-hidden="true"><span>{formatTime(elapsedSeconds())}</span><span>{formatTime(totalSeconds())}</span></div>
            <p class="voice-lab__caption" lang={draft().locale === "th" && tab() !== "sounds" ? "th" : undefined}>{caption()}</p>
          </div>
        </section>
      </div>
      <div class="voice-lab__body">
        <Show when={error()}>
          <div class="voice-lab__error-row" data-kind={errorKind()} role="alert">
            <span class="voice-lab__error-badge">{errorBadge()}</span>
            <p class="voice-lab__error">{error()}</p>
            <Show when={preview.canRetry()}>
              <button type="button" class="voice-lab__retry" onClick={preview.retry}>Retry</button>
            </Show>
          </div>
        </Show>
        <Show when={pendingDisclosure()}>{(pending) => (
          <div class="voice-lab__disclosure-row" role="alertdialog" aria-label="Cloud preview disclosure">
            <p class="voice-lab__disclosure-text">{cloudPreviewDisclosure(pending().provider, pending().profile)}</p>
            <button type="button" class="voice-lab__allow-cloud" onClick={preview.allowCloudPreview}>Allow cloud preview</button>
          </div>
        )}</Show>
        <nav class="voice-lab__tabs" aria-label="Audio settings">
          <button type="button" aria-pressed={tab() === "voice"} onClick={() => switchTab("voice")}><Glyph name="wave" />Voice</button>
          <button type="button" aria-pressed={tab() === "persona"} onClick={() => switchTab("persona")}><Glyph name="persona" />Persona</button>
          <button type="button" aria-pressed={tab() === "sounds"} onClick={() => switchTab("sounds")}><Glyph name="bell" />Sounds</button>
        </nav>
        <Show when={tab() === "voice"}>
          <section>
            <div class="voice-lab__sources">
              <div class="voice-lab__source"><label for="voice-lab-source">Source</label>
                <select id="voice-lab-source" value={draft().source} onChange={(event) => { const next = event.currentTarget.value as VoicePreferences["source"]; preview.cancel(); update({ source: next, chat: next }); refreshDevices() }}>
                  <For each={availableSources()}>{(source) => <option value={source.id}>{source.label}</option>}</For>
                </select>
              </div>
              <div class="voice-lab__source"><label for="voice-lab-locale">Language</label>
                <select id="voice-lab-locale" value={draft().locale} onChange={(event) => { preview.cancel(); update({ locale: event.currentTarget.value as VoicePreferences["locale"] }); refreshDevices() }}>
                  <For each={locales}>{(locale) => <option value={locale.id}>{locale.label}</option>}</For>
                </select>
              </div>
              <Show when={cloudSource() !== undefined}>
                <div class="voice-lab__source"><span>API key profile</span>
                  <span class="voice-lab__profile-readonly" data-ready={cloudBlocked() ? "false" : "true"} aria-disabled={cloudBlocked() ? "true" : undefined} data-tooltip={cloudBlocked() ? setupIssue() : undefined}>{profile() ?? (serverReadiness() ? "Not set" : "Checking…")}</span>
                </div>
              </Show>
            </div>
            <div class="voice-lab__choices voice-lab__voices">
              <For each={voiceRows()}>{(row) => choiceRow(row, row.id === voiceID(), `voice:${draft().source}:${row.id}`, { voices: { ...draft().voices, [draft().source]: row.id } }, () => preview.previewVoiceRow(row.id))}</For>
            </div>
            <Show when={cloudSource() !== undefined}><p class="voice-lab__note voice-lab__hint">{route().speed ? "" : "This route speaks at its natural speed. "}Changes apply the next time you start voice chat.</p></Show>
          </section>
        </Show>
        <Show when={tab() === "persona"}>
          <section>
            <p class="voice-lab__intro">Choose how YCoding replies. Hear the same task in three styles.</p>
            <div class="voice-lab__choices voice-lab__personas">
              <For each={personas}>{(persona) => choiceRow(persona, persona.id === draft().persona, `persona:${persona.id}:${draft().source}:${voiceID()}`, { persona: persona.id }, () => preview.previewPersonaRow(persona.id))}</For>
            </div>
            <p class="voice-lab__note">Persona changes the wording and pace of a reply. Your coding model and permissions stay the same.</p>
          </section>
        </Show>
        <Show when={tab() === "sounds"}>
          <section>
            <p class="voice-lab__intro">Pick a sound for Live Control, then try each cue below.</p>
            <div class="voice-lab__choices">
              <For each={cues}>{(cue) => choiceRow(cue, cue.id === draft().cue, `cue:${cue.id}:${moment()}`, { cue: cue.id }, () => preview.previewCueRow(cue.id), cue.id === "off")}</For>
            </div>
            <div class="voice-lab__cues">
              <For each={moments}>{(item) => <button type="button" disabled={draft().cue === "off"} aria-pressed={moment() === item.id} onClick={() => { setMoment(item.id); preview.previewCueRow(draft().cue, item.id) }}><Glyph name={playingKey() === `cue:${draft().cue}:${item.id}` ? "stop" : "play"} />{item.label}</button>}</For>
            </div>
            <p class="voice-lab__note">Turning off cues keeps spoken replies on.</p>
          </section>
        </Show>
        <Show when={tab() !== "sounds" && route().speed}>
          <div class="voice-lab__speed"><label for="voice-lab-speed">Speaking speed</label>
            <input id="voice-lab-speed" type="range" min="75" max="130" step="5" value={draft().speed} onInput={(event) => { preview.cancel(); update({ speed: Number(event.currentTarget.value) }) }} />
            <output for="voice-lab-speed">{(draft().speed / 100).toFixed(2)}×</output>
          </div>
        </Show>
      </div>
      </div>
      <footer class="voice-lab__foot">
        <p class="voice-lab__note voice-lab__disclosure">{note()}</p>
        <button type="button" class="voice-lab__restore" onClick={() => { preview.cancel(); preview.resetVisuals(); setDraft(clampVoicePreferences(defaultVoicePreferences, serverReadiness())); setTab("voice"); refreshDevices() }}>Reset defaults</button>
        <div class="voice-lab__lineup">
          <button type="button" onClick={close}>Cancel</button>
          <button type="button" class="voice-lab__save" disabled={!speaks()} onClick={save}>Save &amp; try</button>
        </div>
      </footer>
    </div>
  )
}

export function voiceSummary(preferences: VoicePreferences) {
  const lines = voiceSummaries(preferences)
  return `Samples: ${lines.samples} · Chat: ${lines.chat} · Live Control: ${lines.live}`
}

export function VoiceAudioDialog(): JSX.Element {
  const remote = useRemote()
  const [notice, setNotice] = createSignal("")
  const tryout = createAudition(previewEngine(), (state) => { if (state.kind === "error") setNotice((current) => `${current}. ${state.message}`) })
  onCleanup(() => tryout.stop())
  createEffect(() => {
    const current = remote.state()
    if (current.connection.kind !== "connected" || current.transport.kind !== "open") return
    const route = { sessionID: SESSIONLESS_PREVIEW_ID, start: remote.store.startVoice }
    setVoiceSessionlessPreviewRoute(route)
    onCleanup(() => setVoiceSessionlessPreviewRoute((existing) => existing === route ? undefined : existing))
  })
  createEffect(on([voicePreviewRoute, voiceSessionlessPreviewRoute, voiceBusy], () => tryout.stop(), { defer: true }))
  createEffect(on(voiceSettingsOpen, (open) => { if (open) tryout.stop() }))
  let returnFocus: Element | null = null
  return <>
    <Show when={voiceSettingsOpen()}>
      <dialog class="voice-lab" aria-labelledby="voice-lab-title" ref={(element) => { returnFocus = document.activeElement; queueMicrotask(() => { if (!element.open) element.showModal() }) }} onCancel={(event) => event.preventDefault()}>
        <VoiceAudioPanel
          onClose={() => { setVoiceSettingsOpen(false); (returnFocus as HTMLElement | null)?.focus?.() }}
          onSaved={(saved, persisted, cloudPreviewAllowed) => {
            setVoiceSettingsOpen(false)
            setNotice(`${persisted ? "Saved in this browser" : "Saved for this tab only"} · ${voiceSummary(saved)}`)
            if (returnFocus instanceof HTMLElement) returnFocus.focus()
            if (voiceBusy()) {
              setNotice("Saved for the next voice chat. End the current call to try the new voice.")
              return
            }
            const activeRoute = voicePreviewRoute() ?? voiceSessionlessPreviewRoute()
            if (saved.source !== "device" && (cloudPreviewIssue(saved.source, voiceReadiness()) || !cloudPreviewAllowed || !voiceConnection() || !activeRoute)) return
            const saveKey = `try:${Date.now()}`
            tryout.play(buildSpeechRequest(saved, saveKey, voiceReadiness()))
          }}
        />
      </dialog>
    </Show>
    <Show when={notice()}><p class="voice-lab__toast" role="status" ref={() => { const shown = notice(); setTimeout(() => { if (notice() === shown) setNotice("") }, 5200) }}>{notice()}</p></Show>
  </>
}
