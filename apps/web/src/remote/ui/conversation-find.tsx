import { Show, createSignal, onCleanup, onMount, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import type { HistoryFind } from "../store"
import "./conversation-find.css"

export const CONVERSATION_FIND_EVENT = "ycoding:conversation-find"

export function findNotice(result: HistoryFind | "searching" | undefined, further: boolean): string {
  if (result === undefined) return ""
  if (result === "searching") return "Searching…"
  if (result.status === "found") return "Match shown."
  if (result.status === "none") return further ? "No older match." : "No match in this conversation."
  if (result.status === "stopped") return `Search stopped: ${result.error}`
  return "Update the connected device to search the whole conversation."
}

/** Finds text in the open conversation, newest match first, and shows each match in its place. */
export function ConversationFind(props: {
  readonly find: (query: string, before?: string) => Promise<HistoryFind | undefined>
  readonly cancel: () => void
  readonly show: (messageID: string) => void
  readonly close: () => void
}): JSX.Element {
  const [query, setQuery] = createSignal("")
  const [last, setLast] = createSignal<{ readonly query: string; readonly id: string }>()
  const [result, setResult] = createSignal<HistoryFind | "searching">()
  let field: HTMLInputElement | undefined
  let revision = 0
  const text = () => query().trim()
  const older = () => last()?.query === text() ? last()?.id : undefined
  const stop = () => {
    revision += 1
    if (result() === "searching") props.cancel()
    setResult(undefined)
  }
  const search = async () => {
    const wanted = text()
    if (wanted === "") return
    const from = older()
    const current = ++revision
    setResult("searching")
    const found = await props.find(wanted, from)
    if (current !== revision) return
    setResult(found)
    if (found?.status !== "found") return
    setLast({ query: wanted, id: found.id })
    props.show(found.id)
  }
  onMount(() => field?.focus({ preventScroll: true }))
  onCleanup(stop)
  return <form class="conversation-find" role="search" aria-label="Find in conversation"
    onSubmit={(event) => { event.preventDefault(); void search() }}
    onKeyDown={(event) => {
      if (event.key !== "Escape" || event.isComposing) return
      event.preventDefault()
      event.stopPropagation()
      props.close()
    }}>
    <input ref={field} class="input conversation-find__field" type="search" aria-label="Find in conversation" placeholder="Find in conversation" maxlength="256" value={query()}
      onInput={(event) => { stop(); setQuery(event.currentTarget.value) }} />
    <button type="submit" class="button button--secondary" disabled={text() === "" || result() === "searching"}>{older() === undefined ? "Find" : "Older match"}</button>
    <button type="button" class="button button--ghost button--icon" aria-label="Close find" onClick={() => props.close()}><Icon name="close" size={16} /></button>
    <p class="conversation-find__status" role="status"><Show when={result()}>{(value) => findNotice(value(), older() !== undefined)}</Show></p>
  </form>
}
