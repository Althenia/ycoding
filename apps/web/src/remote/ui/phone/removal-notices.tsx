import { For, Show, createSignal } from "solid-js"
import { useRemote } from "../../context"

export function RemovalNotices() {
  const remote = useRemote()
  const removing = remote.select(state => state.mutations.filter(item => item.kind === "remove"), (left, right) => left.length === right.length && left.every((item, i) => item === right[i]))
  return <For each={removing()}>{item => {
    const [checking, setChecking] = createSignal(false)
    const check = async () => {
      if (checking() || item.state !== "unknown") return
      setChecking(true)
      await remote.store.retryMutation(item.id).finally(() => setChecking(false))
    }
    return <p class="notice-strip" role={item.state === "failed" ? "alert" : "status"}>
      <span class="notice-strip__body">{item.state === "sending" ? "Deleting…" : item.state === "unknown" ? "Deletion unconfirmed. Check the original request before trying again." : item.detail ?? "This Session could not be deleted. Check the machine and review it again."}</span>
      <Show when={item.state === "unknown"}><button type="button" class="button button--secondary" disabled={checking() || remote.state().transport.kind !== "open"} onClick={() => void check()}>{checking() ? "Checking…" : "Check deletion"}</button></Show>
      <Show when={item.state === "failed"}><button type="button" class="button button--ghost" onClick={() => remote.store.dismissMutation(item.id)}>Dismiss</button></Show>
    </p>
  }}</For>
}
