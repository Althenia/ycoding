import { For, Show, createSignal } from "solid-js"
import { FocusScenery } from "./workspace-overview"
import { Icon } from "../../ui/icon"
import {
  describeSegmentSource,
  formatElapsedClock,
  formatSegmentStamp,
  textOf,
  type MeetingLanguage,
  type MeetingSegmentView,
  type MeetingTranslationMode,
} from "../meeting"
import type { MeetingIntelligence } from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import "./meeting.css"

const translationModes: readonly { readonly value: MeetingTranslationMode; readonly label: string }[] = [
  { value: "original", label: "Original" },
  { value: "translation", label: "Translation" },
  { value: "both", label: "Both" },
]

export type MeetingTranslationViewProps = {
  readonly segments: readonly MeetingSegmentView[]
  readonly language?: MeetingLanguage
  readonly initialMode?: MeetingTranslationMode
  readonly liveProvider?: string
  readonly liveModel?: string
  readonly targetLanguageCode?: string
  readonly ended?: boolean
  readonly paused?: boolean
  readonly disconnected?: boolean
  readonly error?: string
  readonly readError?: string
  readonly onRefresh?: () => void
  readonly onBack?: () => void
  readonly onOpenTranscript?: () => void
}

function nextTranslationMode(current: MeetingTranslationMode, key: string): MeetingTranslationMode | undefined {
  const index = translationModes.findIndex(item => item.value === current)
  if (key === "Home") return translationModes[0]!.value
  if (key === "End") return translationModes[translationModes.length - 1]!.value
  if (key === "ArrowRight") return translationModes[(index + 1) % translationModes.length]!.value
  if (key === "ArrowLeft") return translationModes[(index - 1 + translationModes.length) % translationModes.length]!.value
  return undefined
}

export function MeetingTranslationView(props: MeetingTranslationViewProps) {
  const [mode, setMode] = createSignal<MeetingTranslationMode>(props.initialMode ?? "both")
  const tabRefs = new Map<MeetingTranslationMode, HTMLButtonElement>()
  const languageLabel = () => (props.language === "th" ? "Thai" : "English")
  const liveTranslateActive = () =>
    props.liveProvider === "google" && props.liveModel === "gemini-4-live-translate"
  const activeTarget = () => props.targetLanguageCode?.trim() || "en"

  const paired = () => props.segments.some(segment => textOf(segment.translatedText)?.trim())

  const switchMode = (next: MeetingTranslationMode, focus = false) => {
    setMode(next)
    if (focus) tabRefs.get(next)?.focus({ preventScroll: true })
  }

  const handleTabKeyDown = (event: KeyboardEvent) => {
    const next = nextTranslationMode(mode(), event.key)
    if (!next) return
    event.preventDefault()
    switchMode(next, true)
  }

  const emptyMessage = () => {
    if (props.readError) return "Meeting transcript could not be loaded. Refresh to retry."
    if (props.ended) return "Meeting ended with no finalized speech segments."
    if (props.disconnected) return "Audio source disconnected. Prior transcript evidence is preserved."
    if (props.paused) return "Recording paused. No paused audio enters the transcript."
    return "No transcript segments captured yet. Original speech and translations will appear here once audio arrives."
  }

  const activeTabID = () => `meeting-translation-tab-${mode()}`
  const activePanelID = () => `meeting-translation-panel-${mode()}`

  return (
    <section class="meeting-translation" aria-label="Meeting translation">
      <div class="meeting-translation__head">
        <span class="meeting-meta">AUDIO & ACCESS</span>
        <h1>Meeting translation</h1>
      </div>

      <Show when={props.error}>
        <p class="meeting-alert" role="alert">{props.error}</p>
      </Show>

      <Show when={props.readError}>
        <div class="meeting-alert meeting-alert--row" role="alert">
          <span>{props.readError}</span>
          <Show when={props.onRefresh}>
            <button type="button" class="button button--secondary button--small" onClick={() => props.onRefresh?.()}>
              <Icon name="refresh" size={14} />
              Refresh
            </button>
          </Show>
        </div>
      </Show>

      <div class="meeting-seg meeting-seg--grid" role="tablist" aria-label="Translation display">
        <For each={translationModes}>{item => (
          <button
            ref={el => { tabRefs.set(item.value, el) }}
            id={`meeting-translation-tab-${item.value}`}
            type="button"
            role="tab"
            aria-selected={mode() === item.value}
            aria-controls={`meeting-translation-panel-${item.value}`}
            tabindex={mode() === item.value ? 0 : -1}
            class={`meeting-seg__btn${mode() === item.value ? " meeting-seg__btn--active" : ""}`}
            onClick={() => switchMode(item.value)}
            onKeyDown={handleTabKeyDown}
          >
            {item.label}
          </button>
        )}</For>
      </div>

      <div
        id={activePanelID()}
        role="tabpanel"
        aria-labelledby={activeTabID()}
        class="meeting-translation__list"
        tabindex="0"
      >
        <For
          each={props.segments}
          fallback={<p class="meeting-empty">{emptyMessage()}</p>}
        >{segment => {
          const src = () => textOf(segment.source)
          const stamp = () => segment.startMs !== undefined ? formatSegmentStamp(segment.startMs) : "--:--"
          const speech = ["remote", "microphone", "system"].includes(src() ?? "")
          const provider = textOf(segment.provider)?.trim()
          const model = textOf(segment.model)?.trim()
          const route = [provider, model].filter(Boolean).join(" / ")
          const original = speech ? textOf(segment.originalText)?.trim() : undefined
          const translated = speech ? textOf(segment.translatedText)?.trim() : undefined
          const single = () => speech && !original && !translated && (route ? provider === "google" && model === "gemini-4-live-translate" : liveTranslateActive())
          const target = () => textOf(segment.targetLanguage)?.trim() || (single() ? activeTarget() : undefined)
          const originalChannel = () => original ?? (translated || single() ? undefined : textOf(segment.text))
          const translationChannel = () => translated ?? (single() ? textOf(segment.text) : undefined)
          return (
            <article class="meeting-translation__card" data-source={src() ?? "unknown"} data-segment={textOf(segment.id)}>
              <div class="meeting-meta">
                {describeSegmentSource(src())} · {stamp()}{route && ` · ${route}`}
              </div>
              <Show when={mode() !== "translation"}>
                <Show when={originalChannel()} fallback={<p class="meeting-meta meeting-translation__missing">Separate original speech was not recorded.</p>}>
                  {text => <p class="meeting-translation__original">{text()}</p>}
                </Show>
              </Show>
              <Show when={mode() !== "original"}>
                <Show when={translationChannel()} fallback={
                  <p class="meeting-meta meeting-translation__missing">
                    {speech ? `Translation unavailable (${languageLabel()}) — runtime has not supplied translated text for this segment.` : "Not a translated speech channel."}
                  </p>
                }>
                  {text => <p class="meeting-translation__translated" lang={target()}>{text()}</p>}
                </Show>
                <Show when={single()}>
                  <p class="meeting-meta meeting-translation__missing">Single-stream live translation ({target()}); separate original text is not stored.</p>
                </Show>
                <Show when={translated && target()}>{language => <span class="meeting-meta">Translation ({language()})</span>}</Show>
              </Show>
            </article>
          )
        }}</For>
      </div>

      <Show when={props.onOpenTranscript || props.onBack}>
        <div class="meeting-empty-actions">
          <Show when={props.onOpenTranscript}>
            <button type="button" class="button button--secondary button--small" onClick={() => props.onOpenTranscript?.()}>
              Open transcript
            </button>
          </Show>
        </div>
      </Show>
      <details class="meeting-translation__more">
        <summary>More</summary>
        <p class="meeting-meta" role="status">
          {paired() ? "Showing recorded speech channels. Missing originals and translations are marked."
            : liveTranslateActive()
              ? `Active live model: google / gemini-4-live-translate (single-stream output to ${activeTarget()}).`
              : "Original speech is shown verbatim. Translation appears only when supplied by the runtime; google / gemini-4-live-translate can also return one translated stream."}
        </p>
          <Show when={props.onBack}>
            <button type="button" class="button button--ghost button--small" onClick={() => props.onBack?.()}>
              Back to meetings
            </button>
          </Show>
      </details>
    </section>
  )
}

export type MeetingEmptyStateProps = {
  readonly selected?: boolean
  readonly elapsedMs?: bigint | number
  readonly notes?: MeetingIntelligence
  readonly ended?: boolean
  readonly interrupted?: boolean
  readonly onOpenTranscript?: () => void
  readonly onNewMeeting?: () => void
  readonly onAudioSources?: () => void
}

export function MeetingEmptyState(props: MeetingEmptyStateProps) {
  const missing = () => !props.selected && !props.notes && props.ended === undefined && !props.interrupted
  const status = () => {
    if (props.interrupted) return "FINALIZATION INTERRUPTED"
    if (props.ended === true) return "MEETING ENDED"
    if (props.ended === false) return "MEETING IN PROGRESS"
    return "MEETINGS"
  }
  const retained = () => props.notes?.segments ?? []
  const speech = () => retained().some(segment => ["remote", "microphone", "system"].includes(textOf(segment.source) ?? "") && textOf(segment.text)?.trim())
  const planText = () => textOf(props.notes?.plan)?.trim()
  const hasNotes = () =>
    Boolean(textOf(props.notes?.summary)?.trim()) ||
    Boolean(planText()) ||
    (props.notes?.findings.length ?? 0) > 0 ||
    (props.notes?.proposals.length ?? 0) > 0

  const title = () => {
    if (missing()) return "No meeting selected"
    if (props.interrupted) return "Finalization interrupted"
    if (speech()) return "Speech captured"
    if (props.ended === false) return "No speech captured yet"
    if (!props.notes) return "Transcript not reported"
    return props.ended ? "No speech detected" : "Meeting status not reported"
  }
  return (
    <section class="meeting-empty-view" aria-label={title()}>
      <div class="meeting-empty-band focus-scenery">
        <FocusScenery />
        <span class="meeting-meta meeting-empty-band__eyebrow">{missing() ? status() : `${status()} · ${formatElapsedClock(props.elapsedMs)}`}</span>
        <h1>{title()}</h1>
      </div>
      <p class="meeting-empty">
        {missing() ? "Choose a recent meeting or start a new one to see its transcript and notes." : props.interrupted
          ? retained().length || hasNotes()
            ? "Retained entries and notes are preserved below. Check the audio source before starting again."
            : "Finalization was interrupted before transcript text arrived. Check the audio source before starting again."
          : retained().length ? "Recorded entries are preserved below." : props.ended === undefined || props.ended && !props.notes
            ? "The transcript has not been confirmed. Check the meeting before starting another one."
          : props.ended
            ? "No transcript was created. Check the audio source before the next call."
            : "No finalized transcript lines yet. Check the audio source or wait for speech."}
      </p>
      <For each={retained()}>{segment => (
        <article class="meeting-note-card">
          <span class="meeting-meta">{describeSegmentSource(textOf(segment.source))} · {segment.startMs === undefined ? "--:--" : formatSegmentStamp(segment.startMs)}</span>
          <p>{textOf(segment.text)}</p>
        </article>
      )}</For>
      <Show when={hasNotes()}>
        <div class="meeting-empty-notes">
          <Show when={textOf(props.notes?.summary)?.trim()}>
            {summary => (
              <section class="meeting-note-card">
                <strong>Summary</strong>
                <p>{summary()}</p>
              </section>
            )}
          </Show>
          <Show when={planText()}>
            {plan => (
              <section class="meeting-note-card">
                <strong>Plan</strong>
                <p>{plan()}</p>
              </section>
            )}
          </Show>
          <For each={[...(props.notes?.findings ?? []), ...(props.notes?.proposals ?? [])]}>{item => (
            <div class="meeting-fact">
              <Icon name="check" size={16} />
              <span>{textOf(item.text)}</span>
            </div>
          )}</For>
        </div>
      </Show>
      <div class="meeting-empty-actions">
        <Show when={props.onOpenTranscript && retained().length > 0}>
          <button type="button" class="button button--secondary" onClick={() => props.onOpenTranscript?.()}>Open transcript</button>
        </Show>
        <Show when={props.onNewMeeting}>
          <button type="button" class="button button--primary" onClick={() => props.onNewMeeting?.()}>
            New meeting
          </button>
        </Show>
        <Show when={props.onAudioSources}>
          <button type="button" class="button button--secondary" onClick={() => props.onAudioSources?.()}>
            Audio sources
          </button>
        </Show>
      </div>
    </section>
  )
}
