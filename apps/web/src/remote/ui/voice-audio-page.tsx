import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { classifyAuditionError, localVoices, type CueMoment } from "../voice-audition"
import {
  chooseVoicePreferences,
  clampVoicePreferences,
  cues,
  defaultVoicePreferences,
  locales,
  personas,
  sampleLine,
  voiceBusy,
  voiceConnection,
  voicePreferences,
  voiceReadiness,
  voiceRoute,
  availableVoiceSources,
  voiceAccount,
  voiceSourceChange,
  voiceSources,
  type VoiceSource,
  type VoicePreferences,
  type VoiceReadiness,
} from "../voice-preference"
import { VoiceAccountPicker, cloudPreviewDisclosure, cloudPreviewIssue, createVoicePreviewController, parseScreenEvent, voiceSummary } from "./voice-audio-settings"
import { voicePreviewRoute, voiceSessionlessPreviewRoute } from "../voice-preference"
import { createVoiceOutput } from "./voice-output"
import "./voice-audio-page.css"

export type VoicePageScreen = 28 | 29 | 30 | 46 | 56
export type VoicePageFocus = "overview" | "provider" | "persona" | "recovery"

export type VoicePageTarget = {
  readonly screen: VoicePageScreen
  readonly focus: VoicePageFocus
  readonly provider?: "geminiLive" | "openaiRealtime"
}

type Row = { readonly id: string; readonly label: string; readonly detail: string }

const bars = 96
const idleBarLevel = (index: number) => {
  const a = index / bars
  const t = a * Math.PI
  return 0.06 + 0.54 * Math.sqrt(Math.sin(t)) * (0.35 + 0.65 * Math.sin(t * 2.7) ** 2) * (0.3 + 0.7 * Math.sin(13 * index) ** 2)
}
const providerNames = { geminiLive: "Gemini Live", openaiRealtime: "OpenAI Realtime" } as const

export const savedVoiceHeading = (label: string, saved: VoiceSource, shown: VoiceSource) =>
  saved === shown ? `${label} selected` : `${label} · ${saved === "device" ? "On this device" : providerNames[saved]} selected`
const moments: readonly { readonly id: CueMoment; readonly label: string; readonly caption: string }[] = [
  { id: "listen", label: "Listen", caption: "Listening starts." },
  { id: "pause", label: "Pause", caption: "Live Control pauses." },
  { id: "done", label: "Done", caption: "The task finishes." },
]

const [activeVoiceScreen, setActiveVoiceScreen] = createSignal<VoicePageScreen | undefined>()

export { activeVoiceScreen, setActiveVoiceScreen }

export function resolveVoicePageScreen(detail: unknown): VoicePageTarget | undefined {
  const screen = parseScreenEvent(detail)
  if (screen === 28) return { screen: 28, focus: "provider", provider: "geminiLive" }
  if (screen === 29) return { screen: 29, focus: "provider", provider: "openaiRealtime" }
  if (screen === 30) return { screen: 30, focus: "persona" }
  if (screen === 46) return { screen: 46, focus: "recovery" }
  if (screen === 56) return { screen: 56, focus: "overview" }
  return undefined
}

export function applyVoiceScreenEvent(detail: unknown): boolean {
  const target = resolveVoicePageScreen(detail)
  if (!target) return false
  setActiveVoiceScreen(target.screen)
  return true
}

const formatTime = (seconds: number) => {
  const safe = Number.isFinite(seconds) && seconds > 0 ? Math.floor(seconds) : 0
  return `${Math.floor(safe / 60)}:${String(safe % 60).padStart(2, "0")}`
}

const errorLabel = (kind: ReturnType<typeof classifyAuditionError>) => {
  if (kind === "busy") return "Service busy"
  if (kind === "profile") return "Profile error"
  if (kind === "output") return "Audio output blocked"
  return "Preview unavailable"
}

function keepAsked(preferences: VoicePreferences, asked: VoiceSource | undefined, readiness: VoiceReadiness | undefined) {
  if (asked !== undefined && preferences.source === asked) return preferences
  return clampVoicePreferences(preferences, readiness)
}

function initialDraft(
  base: VoicePreferences | undefined,
  target: VoicePageTarget | undefined,
  readiness: VoiceReadiness | undefined,
): VoicePreferences {
  const seed = base ?? voicePreferences()
  const next = target?.provider
    ? { ...seed, ...(seed.source === target.provider ? {} : voiceSourceChange(target.provider, readiness)) }
    : seed
  return keepAsked(next, target?.provider, readiness)
}

export function VoiceAudioPage(props: {
  readonly initial?: VoicePreferences
  readonly screen?: VoicePageScreen
  readonly readiness?: VoiceReadiness
  readonly onOpenConversation?: () => void
}): JSX.Element {
  const serverReadiness = () => props.readiness ?? voiceReadiness()
  const currentTarget = (): VoicePageTarget | undefined => resolveVoicePageScreen(props.screen ?? activeVoiceScreen())
  const activeScreen = (): VoicePageScreen => currentTarget()?.screen ?? 56
  const activeFocus = (): VoicePageFocus => currentTarget()?.focus ?? "overview"
  const [draft, setDraft] = createSignal<VoicePreferences>(initialDraft(props.initial, currentTarget(), serverReadiness()))
  const [moment, setMoment] = createSignal<CueMoment>("listen")
  const [deviceVoices, setDeviceVoices] = createSignal<readonly SpeechSynthesisVoice[]>([])
  const [notice, setNotice] = createSignal("")
  const [cueMode, setCueMode] = createSignal(false)
  let asked: VoiceSource | undefined = currentTarget()?.provider
  let draftDirty = false
  let personaRef: HTMLDivElement | undefined
  let recoveryRef: HTMLDivElement | undefined

  const preview = createVoicePreviewController({
    draft,
    readiness: serverReadiness,
    moment,
    isCueMode: cueMode,
    onCueMode: setCueMode,
  })
  const output = createVoiceOutput(preview.cancel)
  let draftRuntime = voiceConnection()?.runtime
  createEffect(on(() => voiceConnection()?.runtime, (runtime) => {
    preview.cancel()
    preview.resetVisuals()
    if (runtime === undefined) return
    const kept = draftDirty && (draftRuntime === undefined || draftRuntime === runtime)
    draftRuntime = runtime
    if (kept) {
      setDraft((previous) => keepAsked(previous, asked, serverReadiness()))
      return
    }
    draftDirty = false
    setNotice("")
    setDraft(initialDraft(props.initial, currentTarget(), serverReadiness()))
  }, { defer: true }))
  const audition = preview.audition
  const levels = preview.levels
  const measuredKey = preview.measuredKey
  const pendingDisclosure = preview.pendingDisclosure
  const playingKey = preview.playingKey

  const scrollFocusedSection = (focus: VoicePageFocus) => {
    const reduced = typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches
    const behavior: ScrollBehavior = reduced ? "auto" : "smooth"
    if (focus === "persona") personaRef?.scrollIntoView({ behavior, block: "center" })
    if (focus === "recovery") recoveryRef?.scrollIntoView({ behavior, block: "center" })
  }

  const applyTarget = (target: VoicePageTarget) => {
    preview.cancel()
    const provider = target.provider
    if (provider) {
      preview.resetVisuals()
      setCueMode(false)
      asked = provider
      setDraft((current) => keepAsked(
        { ...current, ...(current.source === provider ? {} : voiceSourceChange(provider, serverReadiness())) },
        asked,
        serverReadiness(),
      ))
    }
    queueMicrotask(() => scrollFocusedSection(target.focus))
  }

  createEffect(() => {
    const current = serverReadiness()
    if (!current?.choice && !current?.voiceRoutes) return
    setDraft((previous) => {
      const clamped = keepAsked(previous, asked, current)
      if (clamped !== previous) {
        preview.cancel()
        preview.resetVisuals()
      }
      return clamped
    })
  })

  createEffect(on(() => props.screen ?? activeVoiceScreen(), (screen) => {
    const target = resolveVoicePageScreen(screen)
    if (target) applyTarget(target)
    else preview.cancel()
  }, { defer: true }))

  onMount(() => {
    refreshDevices()
    globalThis.speechSynthesis?.addEventListener("voiceschanged", refreshDevices)
    const onScreen = (event: Event) => {
      if (!(event instanceof CustomEvent)) return
      const target = resolveVoicePageScreen(event.detail)
      if (!target) return
      if (activeVoiceScreen() !== target.screen) setActiveVoiceScreen(target.screen)
    }
    window.addEventListener("ycoding-screen", onScreen)
    const initial = currentTarget()
    if (initial) queueMicrotask(() => scrollFocusedSection(initial.focus))
    onCleanup(() => {
      globalThis.speechSynthesis?.removeEventListener("voiceschanged", refreshDevices)
      window.removeEventListener("ycoding-screen", onScreen)
    })
  })

  onCleanup(() => preview.cancel())

  const update = (change: Partial<VoicePreferences>) => {
    draftDirty = true
    preview.resetVisuals()
    setNotice("")
    setDraft((current) => ({ ...current, ...change }))
  }

  const voiceSource = createMemo(() => draft().source)
  const route = () => voiceRoute(voiceSource())
  const cloudSource = () => {
    const source = draft().source
    return source === "device" ? undefined : source
  }
  const availableSources = () => availableVoiceSources(serverReadiness())
  const reachableSource = (id: VoiceSource) => availableSources().some(source => source.id === id)
  const mismatchNotice = () => {
    const readiness = serverReadiness()
    const source = cloudSource()
    if (!readiness || !source || reachableSource(source)) return undefined
    if (!readiness.voiceRoutes && readiness.choice) return `This machine is configured for ${providerNames[readiness.choice]}. Switch voice.provider in ycoding.json to use ${providerNames[source]}.`
    return `This machine has no ${providerNames[source]} account. Add one on the machine to use it.`
  }
  const setupIssue = () => {
    const source = cloudSource()
    return source ? cloudPreviewIssue(source, serverReadiness(), draft().routeToken) : undefined
  }
  const setupFailed = () => !cueMode() && cloudSource() !== undefined && serverReadiness() !== undefined && setupIssue() !== undefined
  const cloudBlocked = () => !cueMode() && cloudSource() !== undefined && setupIssue() !== undefined
  const profile = () => {
    const source = cloudSource()
    if (!source) return undefined
    const readiness = serverReadiness()
    if (readiness?.voiceRoutes) return voiceAccount(readiness, source, draft().routeToken)?.label
    if (readiness?.choice && readiness.choice !== source) return undefined
    return readiness?.profile
  }

  const voiceID = () => draft().source === "device"
    ? draft().voices.device
    : draft().voices[draft().source as "geminiLive" | "openaiRealtime"]
  const localeTag = () => locales.find((locale) => locale.id === draft().locale)!.tag
  const deviceVoice = () => deviceVoices().find((voice) => voice.voiceURI === draft().voices.device)
  const voiceName = () => draft().source === "device" ? deviceVoice()?.name ?? "Choose a voice" : voiceID()
  const personaEntry = () => personas.find((persona) => persona.id === draft().persona)!
  const cueEntry = () => cues.find((cue) => cue.id === draft().cue)!
  const momentEntry = () => moments.find((item) => item.id === moment())!
  const speaks = () => draft().source !== "device" || deviceVoice() !== undefined
  const saved = () => voicePreferences()
  const savedVoiceLabel = () => saved().source === "device"
    ? (deviceVoices().find((item) => item.voiceURI === saved().voices.device)?.name ?? (saved().voices.device || "No device voice"))
    : saved().voices[saved().source]
  const draftMatchesSaved = () => saved().source === draft().source && saved().routeToken === draft().routeToken && saved().voices[saved().source] === voiceID()

  const refreshDevices = () => {
    const available = localVoices(localeTag())
    setDeviceVoices(available)
    if (draft().source === "device" && !available.some((voice) => voice.voiceURI === draft().voices.device) && available[0]) {
      update({ voices: { ...draft().voices, device: available[0].voiceURI } })
    }
  }

  const selectVoice = (rowID: string) => {
    preview.cancel()
    setCueMode(false)
    update({ voices: { ...draft().voices, [draft().source]: rowID } })
  }

  const loadCueLevels = (cue: VoicePreferences["cue"], selectedMoment: CueMoment) => {
    preview.loadCueLevels(cue, selectedMoment, () => cueMode() && draft().cue !== "off" && moment() === selectedMoment)
  }

  const canSave = () => speaks() && reachableSource(draft().source) && (draft().source === "device" || !(serverReadiness()?.voiceRoutes || draft().routeToken) || !!voiceAccount(serverReadiness(), draft().source, draft().routeToken))
  const save = () => {
    if (!canSave()) return
    draftDirty = false
    const result = preview.save(chooseVoicePreferences, true, "save")
    if (voiceBusy()) {
      setNotice("Saved for the next voice chat. End the current call to try the new voice.")
      return
    }
    setNotice(`${result.persisted ? "Saved in this browser" : "Saved for this tab only"} · ${voiceSummary(result.saved)}`)
  }

  const openConversation = () => {
    preview.cancel()
    if (props.onOpenConversation) {
      props.onOpenConversation()
      return
    }
    if (typeof window !== "undefined") {
      window.dispatchEvent(new CustomEvent("ycoding-navigate", { detail: 112 }))
    }
  }

  const voiceRows = createMemo((): readonly Row[] => voiceSource() === "device"
    ? deviceVoices().map((voice) => ({ id: voice.voiceURI, label: voice.name, detail: `${voice.lang} · On this device` }))
    : route().voices.map((voice) => ({ id: voice.id, label: voice.id, detail: voice.description })))

  const progress = () => {
    const state = audition()
    return state.kind === "playing" ? state.progress : 0
  }
  const totalSeconds = () => {
    const state = audition()
    return state.kind === "playing" && state.duration > 0 ? state.duration : 0
  }
  const elapsedSeconds = () => {
    const state = audition()
    return state.kind === "playing" ? state.progress * totalSeconds() : 0
  }
  const errorMessage = () => {
    const state = audition()
    return state.kind === "error" && !(setupFailed() && state.message === setupIssue()) ? state.message : ""
  }
  const pageNotice = () => setupFailed() ? setupIssue() : mismatchNotice()
  const errorKind = () => {
    const message = errorMessage()
    return message ? classifyAuditionError(message) : undefined
  }
  const statusText = () => {
    const state = audition()
    if (state.kind === "loading") return "Starting…"
    if (state.kind === "playing") return state.duration > 0 ? `${Math.ceil(state.duration * (1 - state.progress))}s left` : "Playing"
    if (cueMode() && draft().cue === "off") return "Muted"
    if (state.kind === "error") return "Preview stopped"
    if (voiceBusy()) return "Voice chat active"
    if (!cueMode() && cloudSource() !== undefined && !serverReadiness()) return "Checking…"
    if (setupFailed()) return "Preview unavailable"
    if (!cueMode() && cloudSource() !== undefined && !hasPreviewTransport()) return "Disconnected"
    if (!speaks()) return "No voice"
    return "Ready"
  }
  const hasPreviewTransport = () => voiceConnection()?.key !== undefined && (voicePreviewRoute() ?? voiceSessionlessPreviewRoute()) !== undefined
  const canTryOnSave = () => {
    if (voiceBusy()) return false
    if (draft().source === "device") return speaks()
    return setupIssue() === undefined && hasPreviewTransport()
  }
  const saveLabel = () => serverReadiness() !== undefined && !canTryOnSave() ? "Save" : "Save & try"
  const saveTitle = () => {
    if (serverReadiness() === undefined || canTryOnSave()) return "Save and preview this voice"
    if (voiceBusy()) return "Save now. End voice chat to hear samples."
    if (cloudSource() !== undefined && setupIssue()) return setupIssue()
    if (cloudSource() !== undefined && !hasPreviewTransport()) return "Save now. Connect a machine to preview this voice."
    return "Save"
  }
  const playerHeading = () => {
    if (errorMessage()) return "Preview unavailable"
    if (cueMode()) return `${cueEntry().label}${draft().cue === "off" ? "" : ` · ${momentEntry().label}`}`
    const request = preview.playingRequest()
    if (!request || request.route === "cue") return `${voiceName()} · ${personaEntry().label}`
    const name = request.route === "device" ? deviceVoices().find((voice) => voice.voiceURI === request.voice)?.name : request.voice
    return `${name ?? "Device voice"} · ${personas.find((item) => item.id === request.persona)!.label}`
  }
  const caption = () => {
    const request = preview.playingRequest()
    if (request && request.route !== "cue") return request.text
    if (cueMode()) return draft().cue === "off" ? "Only spoken replies will play." : momentEntry().caption
    return sampleLine(draft().persona, draft().locale)
  }
  const heroKey = () => cueMode() ? `cue:${draft().cue}:${moment()}` : `hero:${draft().source}:${voiceID()}:${draft().persona}`
  const disclosureNote = () => {
    if (draft().source === "device") {
      const missing = deviceVoices().length === 0 ? "No local voices for this language are available in this browser. Choose another language or a provider voice. " : ""
      return `${missing}Device samples play in this browser only and open no microphone, provider, Session or tool. Session voice chat is local only and will not start.`
    }
    const machine = voiceConnection()?.machine ?? "the connected machine"
    const activeProfile = profile()
    return `Voices play from ${machine} through your ${route().label} account${activeProfile ? ` (API key profile “${activeProfile}”)` : ""}, which may charge for audio.`
  }

  return (
    <div class="voice-page" data-voice-screen={String(activeScreen())} data-screen-focus={activeFocus()}>
      <div class="voice-page__intro">
        <p>For voice chat and Live Control</p>
        <span class="voice-page__selected" data-empty={saved().source === "device" && !saved().voices.device ? "true" : "false"}>
          <Icon name="check" size={14} />
          {saved().source === "device" && !saved().voices.device ? "No device voice selected" : savedVoiceHeading(savedVoiceLabel(), saved().source, draft().source)}
        </span>
      </div>

      <Show when={pageNotice()}>
        {(text) => <p class="voice-page__notice" role="status">{text()}</p>}
      </Show>

      <div class="voice-page__grid">
        <section class="voice-page__left" aria-label="Voices">
          <div class="voice-page__providers">
            <div class="voice-page__seg" role="group" aria-label="Voice source" style={{ "--vp-seg-count": String(voiceSources.length) }}>
              <For each={voiceSources}>{(source) => (
                <button
                  type="button"
                  data-provider-option={source.id}
                  aria-pressed={draft().source === source.id}
                  onClick={() => {
                    preview.cancel()
                    setCueMode(false)
                    asked = source.id
                    if (source.id !== draft().source) update(voiceSourceChange(source.id, serverReadiness()))
                    refreshDevices()
                  }}
                >
                  {source.label}
                </button>
              )}</For>
            </div>
            <Show when={cloudSource() !== undefined}>
              <Show when={serverReadiness()?.voiceRoutes} fallback={<span
                class="voice-page__profile"
                role="textbox"
                aria-readonly="true"
                aria-label="API key profile"
                data-ready={cloudBlocked() ? "false" : "true"}
                aria-disabled={cloudBlocked() ? "true" : undefined}
                data-tooltip={cloudBlocked() ? setupIssue() : undefined}
              >
                <Icon name="user" size={14} />
                {profile() ?? (serverReadiness() ? "Not set" : "Checking…")}
              </span>}>
                <VoiceAccountPicker class="voice-page__profile" draft={draft()} readiness={serverReadiness()} onPick={(routeToken) => {
                  preview.cancel()
                  setCueMode(false)
                  update({ routeToken })
                }} />
              </Show>
            </Show>
          </div>

          <div class="voice-page__section-head">
            <h2>Voices</h2>
            <label class="voice-page__locale" for="voice-page-locale">
              <Icon name="globe" size={15} />
              <select
                id="voice-page-locale"
                value={draft().locale}
                onChange={(event) => {
                  preview.cancel()
                  update({ locale: event.currentTarget.value as VoicePreferences["locale"] })
                  refreshDevices()
                }}
              >
                <For each={locales}>{(locale) => <option value={locale.id}>{locale.label}</option>}</For>
              </select>
            </label>
          </div>

          <div class="voice-page__voices">
            <Show
              when={voiceRows().length > 0}
              fallback={<p class="voice-page__choice-note">No local voices for this language are available in this browser.</p>}
            >
              <For each={voiceRows()}>{(row) => {
                const rowKey = () => `voice:${draft().source}:${row.id}`
                const selected = () => row.id === voiceID()
                const playing = () => playingKey() === rowKey()
                return (
                  <div class="voice-page__row" data-selected={String(selected())} data-playing={String(playing())}>
                    <button
                      type="button"
                      class="voice-page__disc"
                      aria-label={playing() ? `Stop preview of ${row.label}` : `Preview ${row.label}`}
                      aria-disabled={cloudBlocked() ? "true" : undefined}
                      data-tooltip={cloudBlocked() ? setupIssue() : undefined}
                      title={playing() ? `Stop preview of ${row.label}` : cloudBlocked() ? setupIssue() : `Preview ${row.label}`}
                      onClick={() => preview.previewVoiceRow(row.id)}
                    >
                      <Icon name={playing() ? "stop" : "play"} size={14} />
                    </button>
                    <button
                      type="button"
                      class="voice-page__select"
                      aria-label={`Use ${row.label}`}
                      aria-pressed={selected()}
                      onClick={() => selectVoice(row.id)}
                    >
                      <span class="voice-page__labels">
                        <strong>{row.label}</strong>
                        <small>{row.detail}</small>
                      </span>
                      <span class="voice-page__mini" aria-hidden="true">
                        <For each={Array.from({ length: 14 }, (_, index) => index)}>{(index) => (
                          <i style={{ height: `${3 + 15 * (rowKey() === measuredKey() ? levels()?.[Math.floor(index * (levels()?.length ?? 0) / 14)] ?? 0 : 0)}px` }} />
                        )}</For>
                      </span>
                      <span class="voice-page__radio" aria-hidden="true">
                        <Show when={selected()}><Icon name="check" size={12} /></Show>
                      </span>
                    </button>
                  </div>
                )
              }}</For>
            </Show>
          </div>
          <Show when={cloudSource() !== undefined && !route().speed}>
            <p class="voice-page__choice-note">This route speaks at its natural speed. Changes apply the next time you start voice chat.</p>
          </Show>
        </section>

        <section class="voice-page__right" aria-label="Preview and style">
          <section class="voice-page__player" aria-label="Voice preview">
            <div class="voice-page__player-head">
              <div class="voice-page__player-title">
                <h3>{playerHeading()}</h3>
                <span role="status">{statusText()}</span>
              </div>
              <Show
                when={errorMessage() && preview.canRetry()}
                fallback={
                  <Show
                    when={!playingKey() && !draftMatchesSaved() && speaks() && !cueMode()}
                    fallback={
                      <button
                        type="button"
                        class="voice-page__btn"
                        aria-label={playingKey() ? "Stop preview" : "Play sample"}
                        aria-disabled={!cueMode() && cloudBlocked() ? "true" : undefined}
                        disabled={cueMode() ? draft().cue === "off" : !speaks()}
                        onClick={() => playingKey() ? preview.cancel() : preview.listen(heroKey())}
                      >
                        <Icon name={playingKey() ? "stop" : "play"} size={14} />
                        {playingKey() ? "Stop" : "Preview"}
                      </button>
                    }
                  >
                    <button type="button" class="voice-page__btn voice-page__btn--primary" disabled={!canSave()} onClick={save}>
                      Use {voiceName()}
                    </button>
                  </Show>
                }
              >
                <button type="button" class="voice-page__btn voice-page__btn--primary" onClick={preview.retry}>Retry</button>
              </Show>
            </div>

            <button
              type="button"
              class="voice-page__wavebtn"
              aria-label={playingKey() ? "Stop waveform preview" : "Play waveform preview"}
              aria-disabled={!cueMode() && cloudBlocked() ? "true" : undefined}
              data-tooltip={!cueMode() && cloudBlocked() ? setupIssue() : undefined}
              disabled={cueMode() ? draft().cue === "off" : !speaks()}
              onClick={() => playingKey() ? preview.cancel() : preview.listen(heroKey())}
            >
              <div class="voice-page__wave" aria-hidden="true" data-measured={levels() ? "true" : "false"} data-loading={audition().kind === "loading" ? "true" : "false"}>
                <For each={Array.from({ length: bars }, (_, index) => index)}>{(index) => (
                  <b
                    classList={{ past: index / bars < progress() }}
                    style={{
                      "--i": index % 7,
                      "--bar-color": `hsl(${160 + index * 0.42} 66% 52%)`,
                      height: `${10 + (levels()?.[index] ?? idleBarLevel(index)) * 84}%`,
                    }}
                  />
                )}</For>
              </div>
              <span class="voice-page__playhead" style={{ left: `${progress() * 100}%` }} aria-hidden="true" />
            </button>

            <div class="voice-page__times" aria-hidden="true">
              <span>{formatTime(elapsedSeconds())}</span>
              <span>{formatTime(totalSeconds())}</span>
            </div>

            <p id="voice-page-caption" class="voice-page__caption" lang={draft().locale === "th" && !cueMode() ? "th" : undefined}>
              {errorMessage() || caption()}
            </p>
          </section>

          <Show when={pendingDisclosure()}>{(pending) => (
            <div class="voice-page__disclosure-card" role="alertdialog" aria-label="Cloud preview disclosure">
              <p>{cloudPreviewDisclosure(pending().provider, pending().profile)}</p>
              <div>
                <button type="button" class="voice-page__btn voice-page__btn--primary" onClick={preview.allowCloudPreview}>Allow cloud preview</button>
              </div>
            </div>
          )}</Show>

          <Show when={errorMessage() || voiceBusy() || activeFocus() === "recovery" && !setupFailed()}>
            <div
              id="voice-page-recovery"
              ref={recoveryRef}
              class="voice-page__recovery"
              data-focused={activeFocus() === "recovery" ? "true" : "false"}
              data-active={errorMessage() ? "true" : "false"}
              data-busy={!errorMessage() && voiceBusy() ? "true" : "false"}
              role={errorMessage() ? "alert" : "status"}
            >
              <Show
                when={errorMessage()}
                fallback={
                  <Show
                    when={voiceBusy()}
                    fallback={
                      <>
                        <div class="voice-page__recovery-head">
                          <strong>No active voice error</strong>
                        </div>
                        <small>If a preview fails, check the message and retry from the player.</small>
                        <div class="voice-page__recovery-states">
                          <span class="voice-page__badge">Service busy</span>
                          <span class="voice-page__badge">Profile error</span>
                          <span class="voice-page__badge">Audio output blocked</span>
                        </div>
                      </>
                    }
                  >
                    <strong>Voice chat is active</strong>
                    <small>End voice chat to play samples. Saved choices apply to the next call.</small>
                  </Show>
                }
              >
                <div class="voice-page__recovery-head">
                  <span class="voice-page__badge">{errorLabel(errorKind() ?? "other")}</span>
                </div>
                <p>{errorMessage()}</p>
              </Show>
            </div>
          </Show>

          <div
            id="voice-page-persona"
            ref={personaRef}
            class="voice-page__choice"
            data-focused={activeFocus() === "persona" ? "true" : "false"}
          >
            <div class="voice-page__choice-head">
              <strong>Persona</strong>
              <div class="voice-page__seg" role="group" aria-label="Persona" style={{ "--vp-seg-count": String(personas.length) }}>
                <For each={personas}>{(persona) => (
                  <button
                    type="button"
                    aria-pressed={draft().persona === persona.id}
                    onClick={() => {
                      preview.cancel()
                      setCueMode(false)
                      update({ persona: persona.id })
                    }}
                  >
                    {persona.label}
                  </button>
                )}</For>
              </div>
            </div>
            <p class="voice-page__choice-note">{personaEntry().detail}</p>
            <div class="voice-page__auditions">
              <For each={personas}>{(persona) => {
                const key = () => `persona:${persona.id}:${draft().source}:${voiceID()}`
                const playing = () => playingKey() === key()
                return (
                  <button
                    type="button"
                    class="voice-page__btn"
                    aria-label={`Preview ${persona.label} persona`}
                    aria-disabled={cloudSource() !== undefined && setupIssue() !== undefined ? "true" : undefined}
                    data-tooltip={cloudSource() !== undefined && setupIssue() !== undefined ? setupIssue() : undefined}
                    disabled={!speaks()}
                    onClick={() => {
                      setCueMode(false)
                      preview.previewPersonaRow(persona.id)
                    }}
                  >
                    <Icon name={playing() ? "stop" : "play"} size={12} />
                    {persona.label}
                  </button>
                )
              }}</For>
            </div>
          </div>

          <div id="voice-page-sounds" class="voice-page__choice" data-focused={activeFocus() === "persona" ? "true" : "false"}>
            <div class="voice-page__choice-head">
              <strong>Sounds</strong>
              <div class="voice-page__seg" role="group" aria-label="Live Control sounds" style={{ "--vp-seg-count": String(cues.length) }}>
                <For each={cues}>{(cue) => (
                  <button
                    type="button"
                    aria-pressed={draft().cue === cue.id}
                    onClick={() => {
                      preview.cancel()
                      setCueMode(true)
                      update({ cue: cue.id })
                      loadCueLevels(cue.id, moment())
                    }}
                  >
                    {cue.label}
                  </button>
                )}</For>
              </div>
            </div>
            <div class="voice-page__auditions">
              <For each={cues.filter((cue) => cue.id !== "off")}>{(cue) => {
                const key = () => `cue:${cue.id}:${moment()}`
                const playing = () => playingKey() === key()
                return (
                  <button
                    type="button"
                    class="voice-page__btn"
                    aria-label={`Preview ${cue.label} cue`}
                    disabled={draft().cue === "off"}
                    onClick={() => {
                      if (draft().cue === "off") return
                      setCueMode(true)
                      preview.previewCueRow(cue.id, moment())
                      loadCueLevels(cue.id, moment())
                    }}
                  >
                    <Icon name={playing() ? "stop" : "play"} size={12} />
                    {cue.label}
                  </button>
                )
              }}</For>
            </div>
            <div class="voice-page__auditions">
              <For each={moments}>{(item) => {
                const key = () => `cue:${draft().cue}:${item.id}`
                const playing = () => playingKey() === key()
                return (
                  <button
                    type="button"
                    class="voice-page__btn"
                    aria-label={`Preview ${item.label} cue`}
                    aria-pressed={moment() === item.id}
                    disabled={draft().cue === "off"}
                    onClick={() => {
                      if (draft().cue === "off") return
                      setMoment(item.id)
                      setCueMode(true)
                      preview.previewCueRow(draft().cue, item.id)
                      loadCueLevels(draft().cue, item.id)
                    }}
                  >
                    <Icon name={playing() ? "stop" : "play"} size={12} />
                    {item.label}
                  </button>
                )
              }}</For>
            </div>
            <p class="voice-page__choice-note">Turning off cues keeps spoken replies on.</p>
          </div>

          <Show when={route().speed}>
            <div class="voice-page__speed">
              <label for="voice-page-speed">Speaking speed</label>
              <input
                id="voice-page-speed"
                type="range"
                min="75"
                max="130"
                step="5"
                value={draft().speed}
                onInput={(event) => {
                  preview.cancel()
                  update({ speed: Number(event.currentTarget.value) })
                }}
              />
              <output for="voice-page-speed">{(draft().speed / 100).toFixed(2)}×</output>
            </div>
          </Show>

          <div class="voice-page__output">
            <div>
              <strong>Output device</strong>
              <small role="status">{output.hint()}</small>
            </div>
            {output.control()}
          </div>
        </section>
      </div>

      <footer class="voice-page__footer">
        <p class="voice-page__disclosure">{disclosureNote()}</p>
        <Show when={notice()}>
          <p class="voice-page__status" role="status">{notice()}</p>
        </Show>
        <div class="voice-page__actions">
          <button type="button" class="voice-page__btn" onClick={openConversation}>
            <Icon name="microphone" size={14} />
            Open voice conversation
            <Icon name="chevron-right" size={14} />
          </button>
          <div class="voice-page__actions-group">
            <button
              type="button"
              class="voice-page__btn voice-page__btn--ghost"
              onClick={() => {
                draftDirty = false
                preview.cancel()
                preview.resetVisuals()
                setCueMode(false)
                output.reset()
                setDraft(clampVoicePreferences(defaultVoicePreferences, serverReadiness()))
                setNotice("")
                refreshDevices()
              }}
            >
              Reset defaults
            </button>
            <button
              type="button"
              class="voice-page__btn voice-page__btn--primary"
              data-preview-ready={canTryOnSave() ? "true" : "false"}
              title={saveTitle()}
              disabled={!canSave()}
              onClick={save}
            >
              {saveLabel()}
            </button>
          </div>
        </div>
      </footer>
    </div>
  )
}
