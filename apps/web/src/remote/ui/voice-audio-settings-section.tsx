import { createEffect, createSignal, For, on, onCleanup, onMount, Show, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { classifyAuditionError, cueLevels, localVoices, renderCue, type AuditionEngine, type CueMoment } from "../voice-audition"
import {
  chooseVoicePreferences,
  clampVoicePreferences,
  cues,
  defaultVoicePreferences,
  locales,
  personas,
  voiceAccount,
  voiceBusy,
  voiceConnection,
  voicePreferences,
  voicePreviewRoute,
  voiceReadiness,
  voiceRoute,
  voiceSessionlessPreviewRoute,
  setVoiceSettingsOpen,
  type VoiceCue,
  type VoicePersona,
  type VoicePreferences,
  type VoiceReadiness,
} from "../voice-preference"
import {
  cloudPreviewDisclosure,
  cloudPreviewIssue,
  createVoicePreviewController,
} from "./voice-audio-settings"
import { createVoiceOutput } from "./voice-output"
import "./voice-audio-settings-section.css"

const meterBars = 37
const providerNames = { geminiLive: "Gemini Live", openaiRealtime: "OpenAI Realtime" } as const

const errorBadgeLabel = (message: string) => {
  const kind = classifyAuditionError(message)
  if (kind === "busy") return "Service busy"
  if (kind === "profile") return "Profile error"
  if (kind === "output") return "Audio output blocked"
  return "Preview unavailable"
}

export function createVoiceSettingsSectionModel(options: {
  readonly initial?: VoicePreferences
  readonly readiness: () => VoiceReadiness | undefined
  readonly engine?: AuditionEngine
  readonly persist?: (saved: VoicePreferences) => boolean
  readonly onSaved?: (saved: VoicePreferences, persisted: boolean) => void
  readonly now?: () => number
}) {
  const persist = options.persist ?? chooseVoicePreferences
  const [draft, setDraft] = createSignal<VoicePreferences>(
    clampVoicePreferences(options.initial ?? voicePreferences(), options.readiness()),
  )
  const [deviceVoices, setDeviceVoices] = createSignal<readonly SpeechSynthesisVoice[]>([])
  const [notice, setNotice] = createSignal("")
  const [cueMode, setCueMode] = createSignal(false)
  const [moment] = createSignal<CueMoment>("listen")

  const preview = createVoicePreviewController({
    draft,
    readiness: options.readiness,
    moment,
    isCueMode: cueMode,
    onCueMode: setCueMode,
    ...(options.engine ? { engine: options.engine } : {}),
    ...(options.now ? { now: options.now } : {}),
  })

  createEffect(on(voicePreferences, (saved) => {
    if (!options.initial && !options.persist) setDraft(clampVoicePreferences(saved, options.readiness()))
  }))

  createEffect(() => {
    const current = options.readiness()
    if (!current?.choice && !current?.voiceRoutes) return
    setDraft((previous) => {
      const clamped = clampVoicePreferences(previous, current)
      if (clamped !== previous) {
        preview.cancel()
        preview.resetVisuals()
      }
      return clamped
    })
  })

  const activeRoute = () => voiceRoute(draft().source)
  const cloudSource = () => {
    const source = draft().source
    return source === "device" ? undefined : source
  }
  const setupIssue = () => {
    const source = cloudSource()
    return source ? cloudPreviewIssue(source, options.readiness(), draft().routeToken) : undefined
  }
  const hasPreviewTransport = () => (voicePreviewRoute() ?? voiceSessionlessPreviewRoute()) !== undefined && voiceConnection()?.key !== undefined
  const localeTag = () => locales.find((locale) => locale.id === draft().locale)!.tag
  const deviceVoice = () => deviceVoices().find((voice) => voice.voiceURI === draft().voices.device)
  const voiceID = () => draft().source === "device" ? draft().voices.device : draft().voices[draft().source]
  const voiceName = () => draft().source === "device" ? deviceVoice()?.name ?? "Choose a voice" : voiceID()
  const personaLabel = () => personas.find((item) => item.id === draft().persona)!.label
  const speaks = () => draft().source !== "device" || deviceVoice() !== undefined || draft().voices.device.length > 0
  const profile = () => {
    const source = cloudSource()
    if (!source) return undefined
    const current = options.readiness()
    if (current?.voiceRoutes) return voiceAccount(current, source, draft().routeToken)?.label
    if (current?.choice && current.choice !== source) return undefined
    return current?.profile
  }

  const previewReady = () => {
    if (voiceBusy()) return false
    if (draft().source === "device") return speaks()
    return setupIssue() === undefined && hasPreviewTransport()
  }

  const subtitle = () => {
    const state = preview.audition()
    if (state.kind === "loading") return "Starting preview…"
    if (state.kind === "playing") {
      return state.duration > 0 ? `Playing · ${Math.ceil(state.duration * (1 - state.progress))}s left` : "Playing preview"
    }
    if (state.kind === "error") return "Preview stopped"
    if (voiceBusy()) return "Voice chat active · end call to play samples"
    const source = cloudSource()
    if (!source) return speaks() ? "Local browser sample · no mic or cloud call" : "No local voice for this language"
    const issue = setupIssue()
    if (issue) return issue
    if (!hasPreviewTransport()) return `${providerNames[source]} · connect a machine to preview`
    const activeProfile = profile()
    return `${providerNames[source]}${activeProfile ? ` · ${activeProfile}` : ""} · audio-only sample`
  }

  const voiceLinkDetail = () => {
    const source = cloudSource()
    if (!source) return `On this device · ${voiceName()}`
    const activeProfile = profile()
    return `${providerNames[source]} · ${voiceName()}${activeProfile ? ` · ${activeProfile}` : ""}`
  }

  const meterMotion = () => {
    const state = preview.audition()
    return state.kind === "playing" ? "moving" : "still"
  }

  const refreshDevices = () => {
    const available = localVoices(localeTag())
    setDeviceVoices(available)
    if (draft().source === "device" && !available.some((voice) => voice.voiceURI === draft().voices.device) && available[0]) {
      setDraft((current) => ({ ...current, voices: { ...current.voices, device: available[0]!.voiceURI } }))
    }
  }

  const persistDraft = (next: VoicePreferences) => {
    const clamped = clampVoicePreferences(next, options.readiness())
    setDraft(clamped)
    const persisted = persist(clamped)
    setNotice(persisted ? "Saved in this browser." : "Saved for this tab only.")
    options.onSaved?.(clamped, persisted)
    return clamped
  }

  const togglePreview = () => {
    const key = `section:${draft().source}:${voiceID()}:${draft().persona}`
    if (preview.playingKey()) {
      preview.cancel()
      return
    }
    setCueMode(false)
    preview.listen(key)
  }

  const setPersona = (persona: VoicePersona) => {
    preview.cancel()
    preview.resetVisuals()
    setCueMode(false)
    const next = persistDraft({ ...draft(), persona })
    if (next.source === "device" && !next.voices.device) return
    if (next.source !== "device" && (setupIssue() || voiceBusy() || !hasPreviewTransport())) return
    preview.listen(`section:${next.source}:${next.voices[next.source]}:${persona}`)
  }

  const setCue = (cue: VoiceCue) => {
    preview.cancel()
    preview.resetVisuals()
    persistDraft({ ...draft(), cue })
    if (cue === "off") {
      setCueMode(false)
      return
    }
    setCueMode(true)
    preview.previewCueRow(cue, "listen")
    preview.loadCueLevels(cue, "listen", () => cueMode() && draft().cue === cue)
  }

  const reset = () => {
    preview.cancel()
    preview.resetVisuals()
    setCueMode(false)
    const next = clampVoicePreferences(defaultVoicePreferences, options.readiness())
    const persisted = persist(next)
    setDraft(next)
    setNotice(persisted ? "Reset to defaults." : "Reset for this tab only.")
    options.onSaved?.(next, persisted)
  }

  const allowCloudPreview = () => {
    preview.allowCloudPreview()
  }

  const barLevels = () => {
    const measured = preview.levels()
    if (!measured || measured.length === 0) return undefined
    return Array.from({ length: meterBars }, (_, index) => measured[Math.floor((index * measured.length) / meterBars)] ?? 0)
  }

  const errorMessage = () => {
    const state = preview.audition()
    return state.kind === "error" ? state.message : ""
  }

  return {
    draft,
    activeRoute,
    cloudSource,
    setupIssue,
    hasPreviewTransport,
    profile,
    voiceName,
    personaLabel,
    playingRequest: preview.playingRequest,
    voiceLinkDetail,
    subtitle,
    previewReady,
    meterMotion,
    barLevels,
    notice,
    errorMessage,
    pendingDisclosure: preview.pendingDisclosure,
    playingKey: preview.playingKey,
    audition: preview.audition,
    canRetry: preview.canRetry,
    retry: preview.retry,
    refreshDevices,
    togglePreview,
    setPersona,
    setCue,
    reset,
    allowCloudPreview,
    cancel: preview.cancel,
    deviceVoices,
  }
}

export function VoiceAudioSettingsSection(props: {
  readonly registerReset?: (handler: (() => void) | undefined) => void
  readonly initial?: VoicePreferences
  readonly readiness?: VoiceReadiness
  readonly onChooseVoice?: () => void
  readonly onOpenConversation?: () => void
  readonly onSaved?: (saved: VoicePreferences, persisted: boolean) => void
  readonly engine?: AuditionEngine
}): JSX.Element {
  const model = createVoiceSettingsSectionModel({
    ...(props.initial ? { initial: props.initial } : {}),
    readiness: () => props.readiness ?? voiceReadiness(),
    ...(props.engine ? { engine: props.engine } : {}),
    ...(props.onSaved ? { onSaved: props.onSaved } : {}),
  })

  const output = createVoiceOutput(model.cancel)
  const reset = () => {
    model.reset()
    output.reset()
  }
  props.registerReset?.(reset)
  onCleanup(() => props.registerReset?.(undefined))
  onMount(() => {
    model.refreshDevices()
    globalThis.speechSynthesis?.addEventListener("voiceschanged", model.refreshDevices)
    onCleanup(() => {
      globalThis.speechSynthesis?.removeEventListener("voiceschanged", model.refreshDevices)
    })
  })
  onCleanup(() => model.cancel())

  const chooseVoice = () => {
    model.cancel()
    if (props.onChooseVoice) {
      props.onChooseVoice()
      return
    }
    setVoiceSettingsOpen(true)
  }

  const openConversation = () => {
    model.cancel()
    if (props.onOpenConversation) {
      props.onOpenConversation()
      return
    }
    if (typeof window !== "undefined") {
      window.dispatchEvent(new CustomEvent("ycoding-navigate", { detail: 112 }))
    }
  }

  const statusTooltip = () => model.setupIssue() ?? (voiceBusy() ? "End voice chat to play samples." : undefined)
  const previewDisabled = () => !model.playingKey() && !model.previewReady()
  const sampleLabel = () => {
    const playing = model.playingRequest()
    return playing?.route === "cue" ? `${cues.find((cue) => cue.id === playing.cue)!.label} · Listen` : `${model.voiceName()} · ${model.personaLabel()}`
  }

  return (
    <section class="voice-sec" aria-label="Voice & audio settings" data-voice-section="56">
      <Show when={!props.registerReset}>
        <header class="voice-sec__head">
          <h1 tabindex="-1">Voice &amp; audio</h1>
          <button type="button" class="voice-sec__reset" onClick={reset}>
            <Icon name="refresh" size={15} />
            Reset
          </button>
        </header>
      </Show>

      <div class="voice-sec__group">
        <h2>Current voice</h2>

        <div
          class="voice-sec__audio"
          data-pid="audition"
          data-preview-ready={model.previewReady() ? "true" : "false"}
        >
          <button
            type="button"
            class="voice-sec__disc"
            aria-label={model.playingKey() ? "Stop preview" : "Play preview"}
            aria-disabled={previewDisabled() ? "true" : undefined}
            data-tooltip={previewDisabled() ? statusTooltip() : undefined}
            title={previewDisabled() ? statusTooltip() : "Play preview"}
            onClick={() => {
              if (model.playingKey()) {
                model.cancel()
                return
              }
              model.togglePreview()
            }}
          >
            <Icon name={model.playingKey() ? "stop" : "play"} size={18} />
          </button>

          <div class="voice-sec__copy">
            <strong>{sampleLabel()}</strong>
            <small role="status">{model.subtitle()}</small>
          </div>

          <div
            class="voice-sec__meter"
            data-motion={model.meterMotion()}
            aria-hidden="true"
          >
            <For each={Array.from({ length: meterBars }, (_, index) => index)}>
              {(index) => {
                const level = () => model.barLevels()?.[index]
                const idle = (index * 17 + 9) % 13
                return (
                  <b
                    style={{
                      "--vs-i": String(index % 7),
                      height: `${level() !== undefined ? 18 + level()! * 78 : 22 + idle * 5}%`,
                    }}
                  />
                )
              }}
            </For>
          </div>
        </div>

        <Show when={model.errorMessage()}>
          {(message) => (
            <div class="voice-sec__alert" data-kind={classifyAuditionError(message())} role="alert">
              <span class="voice-sec__badge">{errorBadgeLabel(message())}</span>
              <p>{message()}</p>
              <Show when={model.canRetry()}>
                <button type="button" class="voice-sec__retry" onClick={model.retry}>Retry</button>
              </Show>
            </div>
          )}
        </Show>

        <Show when={model.pendingDisclosure()}>
          {(pending) => (
            <div class="voice-sec__disclosure" role="alertdialog" aria-label="Cloud preview disclosure">
              <p>{cloudPreviewDisclosure(pending().provider, pending().profile)}</p>
              <button type="button" class="voice-sec__allow" onClick={model.allowCloudPreview}>
                Allow cloud preview
              </button>
            </div>
          )}
        </Show>

        <div class="voice-sec__row" data-pid="lab">
          <div class="voice-sec__label">
            <strong>Choose a voice</strong>
            <small>{model.voiceLinkDetail()}</small>
          </div>
          <button type="button" class="voice-sec__link" aria-label="Open Choose a voice" onClick={chooseVoice}>
            <Icon name="chevron-right" size={18} />
          </button>
        </div>

        <div class="voice-sec__row" data-pid="persona">
          <div class="voice-sec__label">
            <strong>Persona</strong>
            <small>For voice chat and Live Control.</small>
          </div>
          <div class="voice-sec__seg" role="group" aria-label="Persona">
            <For each={personas}>
              {(item) => (
                <button
                  type="button"
                  aria-pressed={model.draft().persona === item.id}
                  onClick={() => model.setPersona(item.id)}
                >
                  {item.label}
                </button>
              )}
            </For>
          </div>
        </div>

        <div class="voice-sec__row" data-pid="tone">
          <div class="voice-sec__label">
            <strong>Sounds</strong>
            <small>Start, pause and end cues.</small>
          </div>
          <div class="voice-sec__seg" role="group" aria-label="Sounds">
            <For each={cues}>
              {(item) => (
                <button
                  type="button"
                  aria-pressed={model.draft().cue === item.id}
                  onClick={() => model.setCue(item.id)}
                >
                  {item.label}
                </button>
              )}
            </For>
          </div>
        </div>
      </div>

      <div class="voice-sec__group">
        <h2>Output</h2>
        <div class="voice-sec__row" data-pid="out">
          <div class="voice-sec__label">
            <strong>Output device</strong>
            <small role="status">{output.hint()}</small>
          </div>
          {output.control()}
        </div>
      </div>

      <section class="voice-sec__group" aria-labelledby="related-pages-heading">
        <h2 id="related-pages-heading">Related pages</h2>
        <div class="voice-sec__row" data-pid="browse-talk">
          <div class="voice-sec__label">
            <strong>Voice conversation</strong>
          </div>
          <button type="button" class="voice-sec__link" aria-label="Open Voice conversation" onClick={openConversation}>
            <Icon name="chevron-right" size={18} />
          </button>
        </div>
      </section>

      <p class="voice-sec__notice">
        {model.cloudSource()
          ? `Cloud voice previews send only the sample line to your configured provider${model.profile() ? ` (API key profile “${model.profile()}”)` : ""} and may charge for audio. No microphone is opened for previews.`
          : "Device samples play in this browser only and open no microphone, provider, Session or tool."}
      </p>
      <Show when={model.notice()}>
        <p class="voice-sec__status" role="status">{model.notice()}</p>
      </Show>
    </section>
  )
}

export { cueLevels, renderCue }
