import { createMemo, createSignal, For, Show, type JSX } from "solid-js"
import { PhoneButton } from "../controls"

export function PageList<T>(props: { items: readonly T[]; children: (item: T) => JSX.Element; size?: number; fallback?: JSX.Element }) {
  const [page, setPage] = createSignal(0)
  const size = () => props.size ?? 40
  const last = () => Math.max(0, Math.ceil(props.items.length / size()) - 1)
  const start = () => Math.min(page(), last()) * size()
  const rows = createMemo(() => props.items.slice(start(), start() + size()))
  let first: HTMLDivElement | undefined
  const step = (delta: number) => {
    setPage(Math.min(page(), last()) + delta)
    first?.focus({ preventScroll: true })
    first?.scrollIntoView({ block: "nearest" })
  }
  return <div class="pd-rows" ref={first} tabindex="-1">
    <For each={rows()} fallback={props.fallback}>{props.children}</For>
    <Show when={last()}>
      <p class="pd-detail" role="status">{start() + 1}–{start() + rows().length} of {props.items.length}</p>
      <div class="pd-actions"><PhoneButton tone="secondary" disabled={!start()} onClick={() => step(-1)}>Previous</PhoneButton><PhoneButton tone="secondary" disabled={start() + rows().length >= props.items.length} onClick={() => step(1)}>Next</PhoneButton></div>
    </Show>
  </div>
}
