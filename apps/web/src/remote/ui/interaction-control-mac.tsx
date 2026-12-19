import { For, onCleanup, onMount, Show } from "solid-js"
import { Icon } from "../../ui/icon"
import { macCapabilityRows, type MacCapabilityFeatures } from "../interaction-control"
import { isAllowedSettingsUrl } from "./interaction-control"

export function MacSetupPanel(props: {
  readonly capabilities: Readonly<Record<string, unknown>>
  readonly features: MacCapabilityFeatures
  readonly machine?: string
  readonly onRefresh: () => void
  readonly onOpenSettings?: (url: string) => void
  readonly onOpenLiveControl?: () => void
}) {
  const rows = () => macCapabilityRows(props.capabilities, props.features)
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
    <div class="mac-setup__band">
      <small>{props.machine ?? "This Mac"}</small>
      <strong>Set up Live Control</strong>
    </div>
    <ul class="mac-setup__list">
      <For each={rows()}>{(row) => (
        <li class="mac-setup__row" data-status={row.status}>
          <Icon name="monitor" size={16} />
          <div class="mac-setup__copy">
            <strong>{row.label}</strong>
            <small>{row.detail}</small>
          </div>
          <span class="mac-setup__status">{row.statusLabel}</span>
          <Show when={row.status === "missing" && props.onOpenSettings && isAllowedSettingsUrl(row.settingsUrl)}>
            <button type="button" class="interaction-control__button" onClick={() => {
              if (isAllowedSettingsUrl(row.settingsUrl)) props.onOpenSettings?.(row.settingsUrl)
            }}>Open Settings</button>
          </Show>
        </li>
      )}</For>
    </ul>
    <div class="mac-setup__actions">
      <Show when={props.onOpenLiveControl}>
        <button type="button" class="interaction-control__button" onClick={props.onOpenLiveControl}>Open Live Control</button>
      </Show>
      <button type="button" class="interaction-control__button" onClick={props.onRefresh}>Recheck access</button>
    </div>
  </section>
}
