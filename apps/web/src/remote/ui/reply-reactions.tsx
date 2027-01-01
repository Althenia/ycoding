import { createSignal, Show } from "solid-js"
import { Icon } from "../../ui/icon"
import type { RemoteMessageView, ReplyRating } from "../projection"
import { assistantCopyText } from "../view-model"
import "./reply-reactions.css"

export function showsReactions(messages: readonly RemoteMessageView[], id: string, running: boolean): boolean {
  if (!isOutputResponse(messages, id)) return false
  return !running || messages.slice(messages.findIndex((message) => message.id === id) + 1).some((message) => message.kind === "user")
}

export function isOutputResponse(messages: readonly RemoteMessageView[], id: string): boolean {
  const index = messages.findIndex((message) => message.id === id)
  if (index < 0) return false
  const start = messages.findLastIndex((message, position) => position < index && message.kind === "user") + 1
  const next = messages.findIndex((message, position) => position > index && message.kind === "user")
  const response = messages.slice(start, next < 0 ? undefined : next).findLast((message) =>
    message.kind === "assistant" && (message.shortened || assistantCopyText(message) !== "" || message.error?.trim()))
  return response?.id === id && response.kind === "assistant" && !response.shortened && response.completed !== undefined && response.retry === undefined
}

export const ratingAfter = (current: ReplyRating | undefined, chosen: ReplyRating): ReplyRating | undefined => (current === chosen ? undefined : chosen)

export function ReplyReactions(props: {
  readonly rating?: ReplyRating
  readonly regenerate: "ready" | "busy" | "hidden"
  readonly onRate: (rating: ReplyRating | undefined) => Promise<string | undefined>
  readonly onRegenerate: () => Promise<string | undefined>
}) {
  const [pending, setPending] = createSignal(false)
  const [error, setError] = createSignal<string>()
  const run = async (action: () => Promise<string | undefined>) => {
    setPending(true)
    setError(undefined)
    setError(await action().finally(() => setPending(false)))
  }
  const thumb = (rating: ReplyRating, label: string) => (
    <button type="button" class="reply-reactions__button" aria-label={label} aria-pressed={props.rating === rating} disabled={pending()} onClick={(event) => { event.stopPropagation(); void run(() => props.onRate(ratingAfter(props.rating, rating))) }}>
      <Icon name={rating === "up" ? "thumbs-up" : "thumbs-down"} size={16} />
    </button>
  )
  return <div class="reply-reactions" role="group" aria-label="Reply reactions" data-copy-skip>
    {thumb("up", "Good reply")}
    {thumb("down", "Bad reply")}
    <Show when={props.regenerate !== "hidden"}>
      <button type="button" class="reply-reactions__button" aria-label="Regenerate reply" disabled={pending() || props.regenerate === "busy"} onClick={(event) => { event.stopPropagation(); void run(props.onRegenerate) }}>
        <Icon name="refresh" size={16} />
      </button>
    </Show>
    <Show when={error()}>{(message) => <span class="reply-reactions__error" role="alert">{message()}</span>}</Show>
  </div>
}
