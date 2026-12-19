import { For, Show, createSignal } from "solid-js"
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
  readonly translations?: Readonly<Record<string, string>>
  readonly liveProvider?: string
  readonly liveModel?: string
  readonly targetLanguageCode?: string
  readonly onOpenTranscript?: () => void
}

export function MeetingTranslationView(props: MeetingTranslationViewProps) {
  const [mode, setMode] = createSignal<MeetingTranslationMode>(props.initialMode ?? "both")
  const languageLabel = () => (props.language === "th" ? "Thai" : "English")
  const liveTranslateActive = () =>
    props.liveProvider === "google" && props.liveModel === "gemini-4-live-translate"
  const activeTarget = () => props.targetLanguageCode?.trim() || "en"

  const translatedOf = (segment: MeetingSegmentView) => {
    const id = textOf(segment.id)
    if (!id || !props.translations) return undefined
    const value = props.translations[id]?.trim()
    return value ? value : undefined
  }

  return (
    <section class="meeting-translation" aria-label="Meeting translation">
      <div class="meeting-translation__head">
        <span class="meeting-meta">AUDIO & ACCESS</span>
        <h1>Meeting translation</h1>
        <p class="meeting-meta" role="status">
          {liveTranslateActive()
            ? `Active live model: google / gemini-4-live-translate (single-stream output to ${activeTarget()}). Separate original text is not retained in the current protocol.`
            : "Paired transcript translation requires google / gemini-4-live-translate and translated segment fields in the meeting protocol. Showing recorded text verbatim."}
        </p>
      </div>

      <div class="meeting-seg" role="tablist" aria-label="Translation display">
        <For each={translationModes}>{item => (
          <button
            type="button"
            role="tab"
            aria-selected={mode() === item.value}
            class={`meeting-seg__btn${mode() === item.value ? " meeting-seg__btn--active" : ""}`}
            onClick={() => setMode(item.value)}
          >
            {item.label}
          </button>
        )}</For>
      </div>

      <div class="meeting-translation__list">
        <For
          each={props.segments}
          fallback={
            <p class="meeting-empty">
              No transcript segments captured yet. Original speech and translations will appear here once audio arrives.
            </p>
          }
        >{segment => {
          const src = () => textOf(segment.source)
          const stamp = () => segment.startMs !== undefined ? formatSegmentStamp(segment.startMs) : "--:--"
          const original = () => textOf(segment.text) ?? ""
          const translated = () => translatedOf(segment)
          return (
            <article class="meeting-translation__card" data-source={src() ?? "unknown"}>
              <div class="meeting-meta">
                {describeSegmentSource(src())} · {stamp()}
              </div>
              <Show when={mode() === "original" || mode() === "both"}>
                <p class="meeting-translation__original">{original()}</p>
              </Show>
              <Show when={mode() === "translation" || mode() === "both"}>
                <Show
                  when={translated()}
                  fallback={
                    <p class="meeting-meta meeting-translation__missing">
                      Translation unavailable ({languageLabel()}) — runtime has not supplied translated text for this segment.
                    </p>
                  }
                >
                  {text => <p class="meeting-translation__translated">{text()}</p>}
                </Show>
              </Show>
            </article>
          )
        }}</For>
      </div>

      <Show when={props.onOpenTranscript}>
        <div>
          <button type="button" class="button button--secondary button--small" onClick={() => props.onOpenTranscript?.()}>
            Open transcript
          </button>
        </div>
      </Show>
    </section>
  )
}

export type MeetingEmptyStateProps = {
  readonly elapsedMs?: bigint | number
  readonly notes?: MeetingIntelligence
  readonly onNewMeeting?: () => void
  readonly onAudioSources?: () => void
}

export function MeetingEmptyState(props: MeetingEmptyStateProps) {
  const hasNotes = () =>
    Boolean(textOf(props.notes?.summary)?.trim()) ||
    (props.notes?.findings.length ?? 0) > 0 ||
    (props.notes?.proposals.length ?? 0) > 0

  return (
    <section class="meeting-empty-view" aria-label="Meeting without speech">
      <div class="meeting-empty-band">
        <span class="meeting-meta">MEETING ENDED · {formatElapsedClock(props.elapsedMs)}</span>
        <h1>No speech detected</h1>
      </div>
      <p class="meeting-empty">
        No transcript was created. Check the audio source before the next call.
      </p>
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
          <For each={[...(props.notes?.findings ?? []), ...(props.notes?.proposals ?? [])]}>{item => (
            <div class="meeting-fact">
              <Icon name="check" size={16} />
              <span>{textOf(item.text)}</span>
            </div>
          )}</For>
        </div>
      </Show>
      <div class="meeting-empty-actions">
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
