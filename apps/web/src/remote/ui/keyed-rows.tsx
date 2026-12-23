import { For, createMemo, type JSX } from "solid-js"

export function KeyedRows<T>(props: {
  readonly rows: readonly T[]
  readonly identity: (row: T) => string
  readonly children: (row: () => T) => JSX.Element
}) {
  const index = createMemo(() => new Map(props.rows.map(row => [props.identity(row), row])))
  return <For each={[...index().keys()]}>{key => {
    const first = index().get(key)!
    return props.children(() => index().get(key) ?? first)
  }}</For>
}
