import { createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { Icon } from "../../ui/icon"
import { macCapabilityRows, type MacCapabilityFeatures } from "../interaction-control"
import { isAllowedSettingsUrl } from "./interaction-control"
import { navigateWorkspace } from "./composer-shortcuts"
import { FocusScenery } from "./workspace-overview"

export function MacSetupPanel(props: {
  readonly capabilities: Readonly<Record<string, unknown>>
  readonly features: MacCapabilityFeatures
  readonly machine?: string
  readonly onRefresh: () => void
  readonly onOpenSettings?: (url: string) => void
  readonly onOpenLiveControl?: () => void
}) {
  const [choices, setChoices] = createSignal<MacCapabilityFeatures>({})
  const selected = () => ({ ...props.features, ...choices() })
  const rows = () => macCapabilityRows(props.capabilities, selected())
  const features = [["macControl", "Mac control"], ["voice", "Voice input"], ["chrome", "Browser control"]] as const
  const recheck = () => props.onRefresh()
  const onVisible = () => {
    if (document.visibilityState === "visible") recheck()
  }
  onMount(() => {
    window.addEventListener("focus", recheck)
    document.addEventListener("visibilitychange", onVisible)
    onCleanup(() => {
      window.removeEventListener("focus", recheck)
      document.removeEventListener("visibilitychange", onVisible)
    })
  })
  return <section class="mac-setup" aria-label="Mac setup">
    <div class="mac-setup__band focus-scenery">
      <FocusScenery />
      <small>{props.machine ?? "This Mac"}</small>
      <strong>Set up Live Control</strong>
    </div>
    <Show when={rows().length > 0} fallback={<p class="mac-setup__empty">No extra device permissions are needed for the selected features.</p>}>
      <ul class="mac-setup__list">
        <For each={rows()}>{(row) => (
          <li class="mac-setup__row" data-status={row.status}>
            <Icon name="monitor" size={16} />
            <div class="mac-setup__copy">
              <strong>{row.label}</strong>
              <small>{row.detail}</small>
            </div>
            <span class="mac-setup__status">{row.statusLabel}</span>
            <Show when={row.status === "missing" && row.key !== "extensionAttended" && props.onOpenSettings && isAllowedSettingsUrl(row.settingsUrl)}>
              <button type="button" class="interaction-control__button" aria-label={`Open Settings for ${row.label}`} onClick={() => {
                if (isAllowedSettingsUrl(row.settingsUrl)) props.onOpenSettings?.(row.settingsUrl)
              }}>Open Settings</button>
            </Show>
          </li>
        )}</For>
      </ul>
    </Show>
    <div class="mac-setup__actions">
      <Show when={props.onOpenLiveControl}>
        <button type="button" class="interaction-control__button" onClick={props.onOpenLiveControl}>Open Live Control</button>
      </Show>
      <button type="button" class="interaction-control__button" onClick={() => navigateWorkspace(61)}>Privacy settings</button>
    </div>
    <details class="mac-setup__more"><summary>More</summary>
    <div class="mac-setup__features" role="group" aria-label="Selected features">
      <For each={features}>{([key, label]) => (
        <button type="button" class="interaction-control__button" aria-label={label} aria-pressed={selected()[key] === true} onClick={() => setChoices({ ...choices(), [key]: !selected()[key] })}>{label}</button>
      )}</For>
    </div>
      <button type="button" class="interaction-control__button" onClick={props.onRefresh}>Recheck access</button>
    </details>
  </section>
}
