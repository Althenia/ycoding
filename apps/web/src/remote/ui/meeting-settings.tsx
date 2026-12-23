import { Show, createEffect, createSignal, on, onCleanup, onMount } from "solid-js"
import { Icon } from "../../ui/icon"
import {
  chooseMeetingPreferences,
  DEFAULT_MEETING_PREFERENCES,
  MEETING_PREFERENCES_KEY,
  meetingPreferences,
  normalizeMeetingPreferences,
  readMeetingPreferences,
  refreshMeetingPreferences,
  resetStoredMeetingPreferences,
  type MeetingLanguage,
  type MeetingPreferences,
  type MeetingSource,
} from "../meeting"
import { SegmentedControl, SettingsGroup, SettingsLink, SettingsRow } from "./settings-rows"
import { SwitchControl } from "./switch-control"
import "./meeting.css"

export type MeetingSettingsPanelProps = {
  readonly value: MeetingPreferences
  readonly onChange: (next: MeetingPreferences) => void
  readonly onReset?: () => void
  readonly onOpenMeetings?: () => void
  readonly onOpenTranslation?: () => void
  readonly scopeNote?: string
}

const sourceChoices: readonly { readonly value: MeetingSource; readonly label: string }[] = [
  { value: "system-audio", label: "System audio" },
  { value: "meet-tab", label: "Meet tab" },
]

const languageChoices: readonly { readonly value: MeetingLanguage; readonly label: string }[] = [
  { value: "en", label: "English" },
  { value: "th", label: "Thai" },
]

export function MeetingSettingsPanel(props: MeetingSettingsPanelProps) {
  const update = (patch: Partial<MeetingPreferences>) => {
    props.onChange({
      source: patch.source ?? props.value.source,
      includeMic: patch.includeMic ?? props.value.includeMic,
      language: patch.language ?? props.value.language,
      followLive: patch.followLive ?? props.value.followLive,
    })
  }

  const reset = () => {
    if (props.onReset) {
      props.onReset()
      return
    }
    props.onChange(DEFAULT_MEETING_PREFERENCES)
  }

  return (
    <section class="meeting-settings" aria-label="Meeting settings">
      <header class="meeting-settings__head">
        <h1>Meetings</h1>
        <button type="button" class="button button--secondary button--small" onClick={reset}>
          Reset
        </button>
      </header>

      <div class="meeting-settings__group">
        <h2>Recording defaults</h2>
        <div class="meeting-settings__card">
          <div class="meeting-settings__row">
            <div class="meeting-settings__copy">
              <strong>Audio source</strong>
              <span class="meeting-meta">Applies to your next meeting.</span>
            </div>
            <div class="meeting-seg" role="group" aria-label="Audio source">
              {sourceChoices.map(choice => (
                <button
                  type="button"
                  class={`meeting-seg__btn${props.value.source === choice.value ? " meeting-seg__btn--active" : ""}`}
                  aria-pressed={props.value.source === choice.value}
                  onClick={() => update({ source: choice.value })}
                >
                  {choice.label}
                </button>
              ))}
            </div>
          </div>

          <label class="meeting-settings__row meeting-settings__row--toggle">
            <div class="meeting-settings__copy">
              <strong>Include my microphone</strong>
              <span class="meeting-meta">Start with your microphone included.</span>
            </div>
            <input
              type="checkbox"
              role="switch"
              class="meeting-switch"
              checked={props.value.includeMic}
              onChange={event => update({ includeMic: event.currentTarget.checked })}
            />
          </label>

          <label class="meeting-settings__row">
            <div class="meeting-settings__copy">
              <strong>Transcript language</strong>
            </div>
            <select
              class="select meeting-settings__select"
              aria-label="Transcript language"
              value={props.value.language}
              onChange={event => {
                const next: MeetingLanguage = event.currentTarget.value === "th" ? "th" : "en"
                update({ language: next })
              }}
            >
              {languageChoices.map(choice => (
                <option value={choice.value} selected={props.value.language === choice.value}>
                  {choice.label}
                </option>
              ))}
            </select>
          </label>

          <label class="meeting-settings__row meeting-settings__row--toggle">
            <div class="meeting-settings__copy">
              <strong>Follow latest speech</strong>
            </div>
            <input
              type="checkbox"
              role="switch"
              class="meeting-switch"
              checked={props.value.followLive}
              onChange={event => update({ followLive: event.currentTarget.checked })}
            />
          </label>
        </div>
      </div>

      <Show when={props.onOpenMeetings}>
        <div class="meeting-settings__group">
          <h2>History</h2>
          <div class="meeting-settings__card">
            <button type="button" class="meeting-settings__link" onClick={() => props.onOpenMeetings?.()}>
              <div class="meeting-settings__copy">
                <strong>Meetings</strong>
                <span class="meeting-meta">Start a meeting or reopen a recap.</span>
              </div>
              <Icon name="chevron-right" size={16} />
            </button>
          </div>
        </div>
      </Show>

      <Show when={props.onOpenTranslation}>
        <div class="meeting-settings__group">
          <h2>Related pages</h2>
          <div class="meeting-settings__card">
            <button type="button" class="meeting-settings__link" onClick={() => props.onOpenTranslation?.()}>
              <div class="meeting-settings__copy">
                <strong>Meeting translation</strong>
              </div>
              <Icon name="chevron-right" size={16} />
            </button>
          </div>
        </div>
      </Show>

      <p class="meeting-meta meeting-settings__note" role="status">
        {props.scopeNote ?? "Saved locally on this device and sent with your next meeting join."}
      </p>
    </section>
  )
}

function openMeetingScreen(detail: number): void {
  if (typeof window === "undefined") return
  window.dispatchEvent(new CustomEvent("ycoding-navigate", { detail }))
}

export function MeetingDefaults(props: { readonly registerReset?: (handler: (() => void) | undefined) => void } = {}) {
  const [value, setValue] = createSignal(readMeetingPreferences(MEETING_PREFERENCES_KEY))
  const [persisted, setPersisted] = createSignal<boolean | undefined>()

  createEffect(on(meetingPreferences, next => {
    setValue(next)
  }, { defer: true }))

  onMount(() => {
    setValue(refreshMeetingPreferences())
    if (typeof window === "undefined") return
    const onStorage = (event: StorageEvent) => {
      if (event.key === MEETING_PREFERENCES_KEY || event.key === null) {
        setValue(refreshMeetingPreferences())
      }
    }
    window.addEventListener("storage", onStorage)
    onCleanup(() => window.removeEventListener("storage", onStorage))
  })

  const apply = (next: MeetingPreferences) => {
    const normalized = normalizeMeetingPreferences(next)
    setValue(normalized)
    setPersisted(chooseMeetingPreferences(normalized))
  }

  const reset = () => {
    setValue(DEFAULT_MEETING_PREFERENCES)
    setPersisted(resetStoredMeetingPreferences())
  }

  props.registerReset?.(reset)
  onCleanup(() => props.registerReset?.(undefined))

  return <>
    <SettingsGroup id="meeting-defaults-heading" title="Recording defaults">
      <SettingsRow label="Audio source" hint="Applies to your next meeting.">
        <SegmentedControl label="Audio source" value={value().source} options={sourceChoices} onChange={(source) => apply({ ...value(), source })} />
      </SettingsRow>
      <SettingsRow label="Include my microphone" hint="Start with your microphone included.">
        <SwitchControl label="Include my microphone" checked={value().includeMic} onToggle={() => apply({ ...value(), includeMic: !value().includeMic })} />
      </SettingsRow>
      <SettingsRow label="Transcript language">
        <select aria-label="Transcript language" value={value().language} onChange={(event) => apply({ ...value(), language: event.currentTarget.value === "th" ? "th" : "en" })}>
          {languageChoices.map((choice) => <option value={choice.value} selected={value().language === choice.value}>{choice.label}</option>)}
        </select>
      </SettingsRow>
      <SettingsRow label="Follow latest speech">
        <SwitchControl label="Follow latest speech" checked={value().followLive} onToggle={() => apply({ ...value(), followLive: !value().followLive })} />
      </SettingsRow>
    </SettingsGroup>
    <SettingsGroup id="meeting-history-heading" title="History">
      <SettingsLink label="Meetings" hint="Start a meeting or reopen a recap." onOpen={() => openMeetingScreen(23)} />
    </SettingsGroup>
    <p class="preferences__notice" role="status">{persisted() === false ? "Could not save on this device. Changes apply for this session only." : "Saved in this browser and sent with your next meeting join."}</p>
  </>
}
