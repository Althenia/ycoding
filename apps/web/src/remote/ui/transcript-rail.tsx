import { For, Show, createMemo, createSelector, createSignal, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { recordedPrompt } from "../view-model"
import "./transcript-nav.css"

export type FollowIntent = "following" | "leaving" | "reading"

export function followState(following: boolean, event: { readonly kind: "scroll" | "content" | "jump" | "top" | "session"; readonly distance: number }): boolean {
  if (event.kind === "top") return false
  if (event.kind === "session" || event.kind === "jump") return true
  if (event.kind === "content") return following
  return event.distance <= (following ? 48 : 1)
}

export function shouldHoldScrollExit(input: {
  readonly intent: FollowIntent
  readonly distance: number
  readonly readingComponent: boolean
}): boolean {
  return input.distance <= 1 && (input.intent === "leaving" || input.intent === "reading" && input.readingComponent)
}

export function navigationTargets(scrollTop: number, following: boolean) {
  return { top: scrollTop > 8, bottom: !following }
}

export function jumpBehavior(): ScrollBehavior {
  return matchMedia("(prefers-reduced-motion: reduce)").matches ? "instant" : "smooth"
}

export function promptPreview(text: string): string {
  const normalized = recordedPrompt(text).text.replace(/\s+/g, " ").trim()
  return normalized.length > 90 ? `${normalized.slice(0, 89)}…` : normalized
}

export type FolioDot = "done" | "running" | "failed"

export type PromptTick = { readonly id: string; readonly text: string; readonly dots: readonly FolioDot[] }

/** One tick per prompt with a dot for every event between it and the next prompt; events before the first prompt are dropped. */
export function promptTicks<T>(items: readonly T[], prompt: (item: T) => { readonly id: string; readonly text: string } | undefined, events: (item: T) => readonly FolioDot[], previous: readonly PromptTick[] = []): readonly PromptTick[] {
  const ticks: PromptTick[] = []
  let current: { readonly id: string; readonly text: string; readonly dots: FolioDot[] } | undefined
  const finish = () => {
    if (!current) return
    const prior = previous[ticks.length]
    const same = prior?.id === current.id && prior.text === current.text && prior.dots.length === current.dots.length && current.dots.every((dot, index) => prior.dots[index] === dot)
    ticks.push(same ? prior : current)
  }
  for (const item of items) {
    const head = prompt(item)
    if (!head) {
      current?.dots.push(...events(item))
      continue
    }
    finish()
    current = { ...head, dots: [] }
  }
  finish()
  return previous.length === ticks.length && ticks.every((tick, index) => tick === previous[index]) ? previous : ticks
}

export const FOLIO_DOTS = 5

export function folioSummary(dots: readonly FolioDot[]): string {
  return (["running", "failed", "done"] as const).flatMap((dot) => {
    const count = dots.filter((entry) => entry === dot).length
    return count === 0 ? [] : [`${count} ${dot}`]
  }).join(" · ")
}

export type Span = { readonly top: number; readonly bottom: number }

export function promptsInView(viewport: Span, prompts: readonly (Span & { readonly id: string })[]): ReadonlySet<string> {
  return new Set(prompts.filter((prompt) => prompt.top < viewport.bottom && prompt.bottom > viewport.top).map((prompt) => prompt.id))
}

export function sameSet(previous: ReadonlySet<string>, next: ReadonlySet<string>): boolean {
  return previous.size === next.size && [...next].every((id) => previous.has(id))
}

export const pillObstacles = "button, a[href], input, select, textarea, summary, .request__actions, .transcript-activity, .transcript-message__receipt, .image-result, .image-result__status, .transcript-message:has(.image-results) > .transcript-message__head, .video-result, .video-result__status, .transcript-message:has(.video-results) > .transcript-message__head"

export function pillClearance(pill: { readonly left: number; readonly width: number; readonly bottom: number; readonly height: number; readonly gap: number }, obstacles: readonly (Span & { readonly left: number; readonly right: number })[]): number {
  return [...obstacles].sort((a, b) => b.top - a.top).reduce((offset: number, row) =>
    row.left < pill.left + pill.width && row.right > pill.left && row.top < pill.bottom - offset && row.bottom > pill.bottom - offset - pill.height
      ? pill.bottom - row.top + pill.gap : offset, 0)
}

export function JumpControls(props: { readonly onTop?: () => void; readonly onBottom?: () => void; readonly onReturn?: () => void; readonly onFind?: () => void; readonly hidden?: boolean; readonly clearance?: number }): JSX.Element {
  return <div class="transcript-navigation__controls" style={{ "margin-block-end": `${props.clearance ?? 0}px` }} classList={{ "transcript-navigation__controls--visible": props.hidden !== true && (props.onTop !== undefined || props.onBottom !== undefined || props.onReturn !== undefined || props.onFind !== undefined) }}><Show when={props.onReturn}>{(jump) => <button type="button" aria-label="Return to previous position" onClick={jump()}><Icon name="undo" size={16} /></button>}</Show><Show when={props.onFind}>{(find) => <button type="button" aria-label="Find in conversation" onClick={find()}><Icon name="search" size={16} /></button>}</Show><Show when={props.onTop}>{(jump) => <button type="button" aria-label="Jump to top" onClick={jump()}><Icon name="arrow-up" size={20} /></button>}</Show><Show when={props.onBottom}>{(jump) => <button type="button" aria-label="Jump to latest" onClick={jump()}><Icon name="arrow-down" size={20} /></button>}</Show></div>
}

export function PromptRail(props: { readonly prompts: readonly PromptTick[]; readonly visible: ReadonlySet<string>; readonly onSelect: (id: string) => void; readonly actions: (id: string) => JSX.Element }): JSX.Element {
  const [focused, setFocused] = createSignal<string>()
  const [hovered, setHovered] = createSignal<string>()
  const [tooltipTop, setTooltipTop] = createSignal(0)
  const ids = createMemo(() => props.prompts.map((prompt) => prompt.id), [], { equals: (previous, next) => previous.length === next.length && previous.every((id, index) => id === next[index]) })
  const previews = createMemo(() => new Map(props.prompts.map((prompt) => [prompt.id, prompt] as const)))
  const inView = createSelector<ReadonlySet<string>, string>(() => props.visible, (id, visible) => visible.has(id))
  const preview = (id: string) => promptPreview(previews().get(id)?.text ?? "")
  const dots = (id: string) => previews().get(id)?.dots ?? []
  let railSlot: HTMLDivElement | undefined
  const revealPrompt = (id: string, button: HTMLButtonElement) => {
    setHovered(id)
    setTooltipTop(button.getBoundingClientRect().top - (railSlot?.getBoundingClientRect().top ?? 0))
  }
  return <div class="transcript-navigation__rail-slot" ref={railSlot}>
    <Show when={ids().length > 0}>
      <nav class="transcript-navigation__rail" aria-label="Conversation prompts">
        <header class="transcript-navigation__map-head"><span>Prompt map</span><span>{ids().length}</span></header>
        <ol class="transcript-navigation__ticks"><For each={ids()}>{(id) => {
          const tick = createMemo(() => previews().get(id))
          const title = createMemo(() => promptPreview(tick()?.text ?? ""))
          const recent = createMemo(() => tick()?.dots.slice(-FOLIO_DOTS) ?? [])
          return <li onFocusIn={() => setFocused(id)} onFocusOut={event => {
            if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setFocused(undefined)
          }}><button type="button" class="transcript-navigation__tick" data-prompt-tick={id} classList={{ "transcript-navigation__tick--visible": inView(id) }} aria-label={`Go to prompt: ${title()}`} aria-current={inView(id) ? "location" : undefined} onMouseEnter={(event) => revealPrompt(id, event.currentTarget)} onMouseLeave={(event) => { if (document.activeElement !== event.currentTarget) setHovered(undefined) }} onFocus={(event) => revealPrompt(id, event.currentTarget)} onBlur={() => setHovered(undefined)} onClick={() => props.onSelect(id)}><span class="transcript-navigation__tick-mark" aria-hidden="true" /><span class="transcript-navigation__tick-title" aria-hidden="true">{title()}</span><Show when={recent().length > 0}><span class="transcript-navigation__dots" aria-hidden="true"><For each={recent()}>{(dot) => <span class="transcript-navigation__dot" data-dot={dot} />}</For></span></Show></button><Show when={focused() === id}>{props.actions(id)}</Show></li>
        }}</For></ol>
      </nav>
      <Show when={hovered()}>{(id) => <div class="transcript-navigation__tooltip" role="tooltip" style={{ top: `${tooltipTop()}px` }}>{preview(id())}<Show when={folioSummary(dots(id()))}>{(summary) => <span class="transcript-navigation__tooltip-meta">{summary()}</span>}</Show></div>}</Show>
    </Show>
  </div>
}
