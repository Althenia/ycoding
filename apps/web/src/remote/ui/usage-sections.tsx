import { Show, type JSX } from "solid-js"
import { LoadingPlaceholder } from "./loading"
import type { UsageSection } from "./usage-model"

export function UsageHeading(props: { readonly level: 2 | 3; readonly id?: string; readonly children: JSX.Element }) {
  return props.level === 2 ? <h2 class="usage-section-title" id={props.id}>{props.children}</h2> : <h3 id={props.id}>{props.children}</h3>
}


export function UsageSectionFeedback(props: {
  readonly state: UsageSection<unknown> | undefined
  readonly connected: boolean
  readonly label: string
  readonly kind?: "usage" | "chart"
  readonly retained?: boolean
  readonly preparingTimedOut?: boolean
  readonly offline?: string
  readonly retry?: () => void
}) {
  const phase = () => props.state?.phase
  const timedOutPreparing = () => phase() === "preparing" && props.preparingTimedOut === true
  const retry = () => <Show when={props.retry}><button class="button button--secondary" type="button" disabled={!props.connected} onClick={props.retry}>Retry</button></Show>
  return <>
    <Show when={!props.connected && !props.state?.data && props.offline && phase() !== "error" && phase() !== "unsupported"}>
      <p class="usage-message" role="status">{props.offline}</p>
    </Show>
    <Show when={props.connected && props.retained !== true && props.state?.data === undefined && !timedOutPreparing() && (phase() === undefined || phase() === "loading" || phase() === "preparing")}>
      <LoadingPlaceholder kind={props.kind ?? "usage"} label={phase() === "preparing" ? `Preparing ${props.label}…` : `Loading ${props.label}…`} />
    </Show>
    <Show when={props.retained !== true && timedOutPreparing()}>
      <p class="usage-message" role="status">Still preparing {props.label}. {retry()}</p>
    </Show>
    <Show when={phase() === "error"}>
      <p class="usage-message" role="alert">{props.state?.message} {retry()}</p>
    </Show>
    <Show when={phase() === "unsupported"}><p class="usage-message" role="status">{props.state?.message ?? "Update YCoding on this machine to see usage."}</p></Show>
  </>
}
