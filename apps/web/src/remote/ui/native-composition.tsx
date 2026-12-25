import { For, Match, Show, Switch, createMemo, createSignal, useContext, type JSX } from "solid-js"
import type { Component, Composition } from "@ycoding-ai/remote/atelier"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { AtelierData } from "./atelier-data"
import { EvidenceContext } from "./evidence-context"
import { EvidenceSource, type Line } from "./evidence-source"
import "./evidence-desk.css"

export const interruptedUpdate = "Interrupted update · the unfinished view is not shown"
export type AnswerOrigin = { readonly messageID: string; readonly ordinal: number }

export function NativeContent(props: {
  readonly item: Component
  readonly initialRows?: readonly number[]
  readonly onRows?: (rows: readonly number[]) => void
  readonly initialLine?: Line
  readonly lineActive?: boolean
  readonly onLine?: (line: Line | undefined) => void
}) {
  const kind = () => props.item.kind
  return <Switch fallback={<p class="evidence-reading__text">{props.item.text || "No output reported."}</p>}>
    <Match when={["chart", "table", "diagram", "artifact"].includes(kind())}>
      <AtelierData item={props.item} initialRows={props.initialRows} onRows={props.onRows} />
    </Match>
    <Match when={props.item.text && ["code", "diff", "terminal", "test", "tool"].includes(kind())}>
      <EvidenceSource text={props.item.text} initialLine={props.initialLine} lineActive={props.lineActive} onLine={props.onLine}
        language={kind() === "tool" ? "Tool output" : undefined}
        kind={kind() === "diff" ? "diff" : kind() === "code" || kind() === "tool" ? "code" : "terminal"} />
    </Match>
  </Switch>
}

export function NativeCard(props: { readonly item: Component; readonly origin?: AnswerOrigin }) {
  return <Show when={JSON.stringify(props.item)} keyed>{_ => <Workspace item={props.item} origin={props.origin} />}</Show>
}

function Workspace(props: { readonly item: Component; readonly origin?: AnswerOrigin }) {
  const desk = useContext(EvidenceContext)
  const [rows, setRows] = createSignal<readonly number[]>([])
  const [line, setLine] = createSignal<Line>()
  const [expanded, expand] = createSignal<{ trigger: HTMLElement; height: number }>()
  let slot!: HTMLDivElement
  const content = <div class="native-card__content"><NativeContent item={props.item} onRows={setRows} onLine={setLine} /></div>
  return <section class="native-card" data-component={props.item.id} data-kind={props.item.kind} aria-label={props.item.title}>
    <header>
      <div><span class="evidence-kicker">{props.origin ? "Model composition" : "Recorded tool"} · {props.item.kind}</span><h3>{props.item.title}</h3></div>
      <Show when={desk && props.origin}>{origin => <button type="button" class="button button--ghost button--icon" aria-label={`Inspect reply containing ${props.item.title}`} data-tooltip="Inspect reply" onClick={() => desk?.openComponent(origin().messageID, origin().ordinal, props.item, rows(), line())}><Icon name="target" size={16} /></button>}</Show>
      <button type="button" class="button button--ghost button--icon" aria-label={`Expand ${props.item.title}`} data-tooltip="Expand workspace" aria-haspopup="dialog" aria-expanded={!!expanded()} onClick={event => expand({ trigger: event.currentTarget, height: slot.getBoundingClientRect().height })}><Icon name="maximize" size={16} /></button>
    </header>
    <div ref={slot} style={{ "block-size": expanded() ? `${expanded()!.height}px` : undefined }}><Show when={!expanded()}>{content}</Show></div>
    <Show when={expanded()}>{workspace =>
      <Modal class="overlay--sheet native-workspace" label={props.item.title} returnFocus={workspace().trigger} onClose={() => expand(undefined)}>
        <div class="native-card__workspace" tabindex="-1" autofocus role="group" aria-label={props.item.title}><span class="evidence-kicker">{props.origin ? "Model composition" : "Recorded tool"} · {props.item.kind}</span>{content}</div>
      </Modal>}
    </Show>
  </section>
}

export function NativeComposition(props: { readonly value: Composition & { readonly sourceHidden?: boolean }; readonly origin: AnswerOrigin; readonly children: JSX.Element }) {
  const components = createMemo(() => new Map(props.value.components.map(item => [item.id, item])))
  return <div class="native-composition">
    <For each={[...components().keys()]}>{id => <NativeCard item={components().get(id)!} origin={props.origin} />}</For>
    <Show when={props.value.issue}>{issue => <p class="evidence-caution" role="status">{issue()}{props.value.sourceHidden ? "" : ". The original text is available below."}</p>}</Show>
    <Show when={!props.value.sourceHidden}><details open={!!props.value.issue && !props.value.components.length}><summary>Component source</summary>{props.children}</details></Show>
  </div>
}
