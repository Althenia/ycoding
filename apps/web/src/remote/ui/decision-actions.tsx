import { Show, type JSX } from "solid-js"

export type DecisionReply = "once" | "always" | "reject"

export function DecisionActions(props: {
  readonly disabled: boolean
  readonly allowDisabled?: boolean
  readonly session: boolean
  readonly decide: (reply: DecisionReply) => void
}): JSX.Element {
  const allowDisabled = () => props.disabled || props.allowDisabled === true
  return <div class="request__actions" onKeyDown={event => {
    if (event.defaultPrevented || event.isComposing || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return
    if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault()
    if (event.repeat || !["n", "y", "a"].includes(event.key)) return
    const action = event.currentTarget.querySelector<HTMLButtonElement>(`[data-decision-key="${event.key}"]:enabled`)
    if (!action) return
    event.preventDefault()
    action.click()
  }}>
    <button type="button" class="button button--ghost button--small" data-decision-key="n" disabled={props.disabled} onClick={() => props.decide("reject")}>Deny</button>
    <button type="button" class="button button--ghost button--small" data-decision-key="y" disabled={allowDisabled()} onClick={() => props.decide("once")}>Allow once</button>
    <Show when={props.session}><button type="button" class="button button--ghost button--small" data-decision-key="a" disabled={allowDisabled()} onClick={() => props.decide("always")}>Allow for this Session</button></Show>
  </div>
}
