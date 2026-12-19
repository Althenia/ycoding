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
  readonly retry: () => void
}) {
  const phase = () => props.state?.phase
  return <>
    <Show when={props.connected && props.retained !== true && props.state?.data === undefined && (phase() === undefined || phase() === "loading" || phase() === "preparing")}>
      <LoadingPlaceholder kind={props.kind ?? "usage"} label={phase() === "preparing" ? `Waiting for this machine to prepare ${props.label}…` : `Loading ${props.label}…`} />
    </Show>
    <Show when={phase() === "error"}>
      <p class="usage-message" role="alert">{props.state?.message} <button class="button button--secondary" type="button" disabled={!props.connected} onClick={props.retry}>Retry</button></p>
    </Show>
    <Show when={phase() === "unsupported"}><p class="usage-message" role="status">{props.state?.message ?? "Update YCoding on this machine to see usage."}</p></Show>
  </>
}
