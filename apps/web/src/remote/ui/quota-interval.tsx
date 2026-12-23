import { For, Show, createEffect, createSignal, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import "./quota-interval.css"

export const DEFAULT_QUOTA_INTERVAL_SECONDS = 300
export const MIN_QUOTA_INTERVAL_SECONDS = 1
export const MAX_QUOTA_INTERVAL_SECONDS = 86_400

export type QuotaIntervalPreset = {
  readonly seconds: number
  readonly label: string
}

export const QUOTA_INTERVAL_PRESETS: readonly QuotaIntervalPreset[] = [
  { seconds: 60, label: "1 minute" },
  { seconds: 300, label: "5 minutes" },
  { seconds: 600, label: "10 minutes" },
  { seconds: 1_800, label: "30 minutes" },
]

export type QuotaIntervalProps = {
  readonly children?: JSX.Element
  readonly variant?: "settings" | "limits"
  readonly intervalSeconds?: number
  readonly configured?: boolean
  readonly providerCount?: number
  readonly lastCheckedLabel?: string
  readonly status?: "ready" | "saving" | "unavailable" | "error"
  readonly errorMessage?: string
  readonly readOnly?: boolean
  readonly onSave?: (seconds: number) => Promise<void> | void
  readonly onRefresh?: () => void
  readonly onOpenSettings?: () => void
}

export function formatQuotaInterval(seconds: number): string {
  if (seconds === 1) return "1 second"
  if (seconds === 60) return "1 minute"
  if (seconds > 60 && seconds % 60 === 0 && seconds >= 300) return `${seconds / 60} minutes`
  return `${seconds} seconds`
}

export function parseQuotaIntervalSeconds(raw: string): number | undefined {
  const trimmed = raw.trim()
  if (!/^\d+$/.test(trimmed)) return undefined
  const value = Number(trimmed)
  if (!Number.isSafeInteger(value)) return undefined
  if (value < MIN_QUOTA_INTERVAL_SECONDS || value > MAX_QUOTA_INTERVAL_SECONDS) return undefined
  return value
}

export function QuotaInterval(props: QuotaIntervalProps): JSX.Element {
  const reported = () => props.intervalSeconds
  const effective = () => reported() ?? DEFAULT_QUOTA_INTERVAL_SECONDS
  const [pending, setPending] = createSignal<number | undefined>()

  createEffect(() => {
    if (props.status !== "saving") setPending(undefined)
  })

  const canWrite = () =>
    props.onSave !== undefined && !props.readOnly && props.status !== "unavailable" && props.status !== "saving"

  const activeSeconds = () => pending() ?? effective()
  const isError = () => props.status === "error" || (props.errorMessage !== undefined && props.errorMessage !== "")
  const heading = () => (props.variant === "limits" ? "Quota checks" : "Refresh provider quotas")
  const intervalStatus = () => {
    if (reported() === undefined) return "Default · not reported by runtime"
    if (props.configured === true) return "Configured interval"
    if (props.configured === false) return "Default interval"
    return "Effective interval"
  }

  const choose = (seconds: number) => {
    if (!canWrite() || props.onSave === undefined) return
    setPending(seconds)
    void Promise.resolve(props.onSave(seconds)).catch(() => {
      setPending(undefined)
    })
  }

  return (
    <section class={props.variant === "limits" ? "quota-interval quota-interval--limits" : "quota-interval"} aria-label={heading()}>
      <Show when={props.variant !== "limits"}>
        <div class="quota-interval__head">
          <h3 class="quota-interval__title">{heading()}</h3>
          <span class="quota-interval__meta">{intervalStatus()}</span>
        </div>
      </Show>

      <Show when={props.variant === "limits"}>
        <div class="quota-interval__metrics">
          <div class="quota-interval__metric">
            <small>Quota checks</small>
            <strong>{reported() === undefined ? "Interval not reported" : formatQuotaInterval(effective())}</strong>
          </div>
          <div class="quota-interval__metric">
            <small>Providers</small>
            <strong>{props.providerCount ?? 0}</strong>
          </div>
        </div>
      </Show>

      {props.children}

      <Show when={props.variant !== "limits"}>
      <div class="quota-interval__presets" role="group" aria-label="Quota refresh interval">
        <For each={QUOTA_INTERVAL_PRESETS}>
          {(preset) => (
            <button
              type="button"
              class="quota-interval__preset"
              aria-pressed={activeSeconds() === preset.seconds}
              disabled={!canWrite()}
              onClick={() => choose(preset.seconds)}
            >
              {preset.label}
            </button>
          )}
        </For>
      </div>
      </Show>

      <div class="quota-interval__actions">
        <Show when={props.onRefresh !== undefined}>
          <button type="button" class="button button--secondary quota-interval__action" onClick={() => props.onRefresh?.()}>
            <Icon name="refresh" />
            <span>Refresh quotas</span>
          </button>
        </Show>
        <Show when={props.onOpenSettings !== undefined}>
          <button type="button" class="button button--secondary quota-interval__action" onClick={() => props.onOpenSettings?.()}>
            <span>Refresh interval</span>
          </button>
        </Show>
      </div>

      <Show when={isError()}>
        <div class="quota-interval__error" role="alert">
          <span>{props.errorMessage || "Couldn’t update the quota refresh interval."}</span>
          <Show when={props.onSave !== undefined}>
            <button
              type="button"
              class="quota-interval__action"
              onClick={() => choose(pending() ?? effective())}
            >
              Retry
            </button>
          </Show>
        </div>
      </Show>

      <Show when={props.variant === "limits"} fallback={
        <p class="quota-interval__note">
        <Show when={props.lastCheckedLabel}>
          {(label) => <span>{label()} · </span>}
        </Show>
        Configure <code>provider_usage.refresh_interval_seconds</code> (1–86400 s, default 300 s) in global config;
        Location reload applies changes without restart.
        <Show when={props.onSave === undefined || props.status === "unavailable" || props.readOnly}>
          <span> Live editing requires a typed local configuration operation.</span>
        </Show>
      </p>
      }>
        <Show when={props.lastCheckedLabel}>{(label) => <p class="quota-interval__note">{label()}</p>}</Show>
      </Show>
    </section>
  )
}
