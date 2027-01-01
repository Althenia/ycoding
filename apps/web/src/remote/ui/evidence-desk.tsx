import { For, Show, createMemo, createSignal, onMount, type JSX } from "solid-js"
import { Markdown } from "./markdown"
import { answerProse } from "./intelligent/answer"
import { AtelierStream } from "@ycoding-ai/remote/atelier"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { useRemote } from "../context"
import { formatPartDuration } from "../projection"
import { historyKey } from "./timeline-model"
import { NativeContent } from "./native-composition"
import type { EvidenceContextValue } from "./evidence-context"
import { evidenceReference, resultComponent, type EvidenceItem } from "./evidence-model"
import { EvidenceSource } from "./evidence-source"
import "./evidence-desk.css"

const stamp = (item: EvidenceItem) => item.started === undefined ? undefined : new Date(item.started).toLocaleTimeString()
const title = (item: EvidenceItem) => resultComponent(item)?.title ?? item.node.label
const stateWord = (item: EvidenceItem) => item.status === "unknown" ? "Unknown" : item.node.state === "done" ? "Done" : item.node.state === "failed" ? "Failed" : item.node.state
const action = "button button--small button--ghost"

export function EvidenceReading(props: { readonly desk: Pick<EvidenceContextValue, "marked" | "mark">; readonly item: EvidenceItem; readonly label: string; readonly stale: boolean }) {
  const item = () => props.item
  const pick = () => props.desk.marked(item()).pick
  const component = createMemo(() => resultComponent(item()))
  const printed = () => {
    const answer = item().answer
    return answer ? answerProse(answer.text) : item().output
  }
  const viewable = () => {
    const answer = item().answer
    if (!answer?.text.includes("```ycoding-ui")) return answer
    const compiled = AtelierStream.compile(answer.text)
    return compiled.blocks.length || compiled.legacy.length ? answer : undefined
  }
  const meta = () => {
    const start = item().started
    const end = item().completed
    const duration = start !== undefined && end !== undefined && end >= start ? formatPartDuration(end - start) : undefined
    return [stamp(item()), duration].filter(Boolean).join(" · ")
  }
  return <article class="evidence-reading" data-state={item().node.state} aria-label={props.label}>
    <div class="evidence-reading__info"><span class="evidence-kicker">{props.label}{item().pick?.componentID ? " · Model composition" : ""}</span><span>{meta()}</span></div>
    <h3><span class="evidence-reading__state">{stateWord(item())}</span>{component()?.title ?? item().node.label}</h3>
    <Show when={props.stale}><p role="status" class="evidence-caution">This revision changed or left the loaded history. The original is shown for reference only.</p></Show>
    <Show when={item().preview}><code class="evidence-reading__command">{item().preview}</code></Show>
    <Show when={item().error}><p class="evidence-caution">{item().error}</p></Show>
    <Show when={component()} fallback={<Show when={viewable()} fallback={<Show when={printed() ?? item().node.summary}>{text => <p class="evidence-reading__text">{text()}</p>}</Show>}>
      {answer => <div class="evidence-reading__answer"><Markdown text={answer().text} assistant={{ messageID: answer().messageID, ordinal: answer().ordinal }} /></div>}
    </Show>}>
      {result => <NativeContent item={result()} initialRows={pick()?.rows} initialLine={!pick()?.file ? pick()?.line : undefined}
        lineActive={!!pick()?.line && !pick()?.file}
        onRows={rows => props.desk.mark(item(), { componentID: item().pick?.componentID, rows })}
        onLine={line => props.desk.mark(item(), { componentID: item().pick?.componentID, line })} />}
    </Show>
    <Show when={item().notice}><p class="evidence-caution">{item().notice}</p></Show>
  </article>
}

export function EvidenceDesk(props: { readonly desk: EvidenceContextValue; readonly phone: boolean }): JSX.Element {
  const desk = props.desk
  const remote = useRemote()
  const selection = () => desk.visible()!
  const item = () => selection().item
  const other = () => selection().other
  const [expanded, expand] = createSignal(false)
  const [choosing, choose] = createSignal(false)
  const [query, search] = createSignal("")
  const stale = () => !desk.current(item()) || !!other() && !desk.current(other()!)
  const pair = () => [item(), ...(other() ? [other()!] : [])]
  const marked = createMemo(() => pair().map(desk.marked))
  const attachable = createMemo(() => !stale() && marked().every(entry => !!evidenceReference(entry)))
  const candidates = createMemo(() => choosing() ? desk.events().filter(entry => entry.node.kind === item().node.kind &&
    (entry.node.id !== item().node.id || entry.node.messageID !== item().node.messageID) && entry.terminal === item().terminal &&
    `${entry.node.label} ${entry.preview ?? ""} ${entry.node.state}`.toLowerCase().includes(query().trim().toLowerCase())) : [])
  const opener = document.activeElement
  const returnTo = () => opener instanceof HTMLElement && opener.isConnected ? opener : document.querySelector<HTMLElement>('.atelier-tabs [aria-selected="true"]') ?? document.body
  let host: HTMLElement | undefined
  const compare = (entry?: EvidenceItem) => {
    desk.compare(entry)
    choose(false)
    const body = host?.querySelector<HTMLElement>(".evidence-desk__body")
    if (body) body.scrollTop = 0
    host?.focus({ preventScroll: true })
  }
  const dismiss = () => {
    desk.close()
    returnTo().focus({ preventScroll: true })
  }
  const escape: JSX.EventHandler<HTMLElement, KeyboardEvent> = event => {
    if (props.phone || event.defaultPrevented || event.isComposing || event.key !== "Escape") return
    event.preventDefault()
    if (choosing()) {
      choose(false)
      host?.focus({ preventScroll: true })
      return
    }
    if (!desk.back()) dismiss()
  }
  const attach = () => {
    const selected = item()
    if (!desk.attach(marked())) return
    if (props.phone) desk.focus(selected)
    window.dispatchEvent(new Event("ycoding:composer-expand"))
    queueMicrotask(() => document.querySelector<HTMLTextAreaElement>(".composer-resident:not([inert]) .composer__input, .phone-compose .composer__input:enabled")?.focus({ preventScroll: true }))
  }
  onMount(() => { if (!props.phone) host?.focus({ preventScroll: true }) })
  const contents = () => <section ref={host} tabindex="-1" autofocus={props.phone} onKeyDown={escape} aria-label={other() ? "Compare attempts" : "Recorded evidence"} class="evidence-desk" data-event={item().node.id} data-wide={expanded() ? "" : undefined}>
    <header class="evidence-desk__head">
      <span class="evidence-kicker"><Icon name="target" size={16} />{other() ? "Compare attempts" : "Recorded evidence"}</span>
      <Show when={!props.phone}>
        <button class={action} type="button" aria-label={expanded() ? "Restore workspace" : "Expand workspace"} data-tooltip={expanded() ? "Restore workspace" : "Expand workspace"} aria-pressed={expanded()} onClick={() => expand(!expanded())}><Icon name={expanded() ? "panel-left" : "maximize"} size={16} /></button>
        <button class={action} type="button" aria-label="Close evidence" data-tooltip="Close evidence" onClick={dismiss}><Icon name="close" size={16} /></button>
      </Show>
    </header>
    <div class="evidence-desk__body" data-linked={!other() && item().files.length && !choosing() ? "" : undefined}>
      <Show when={remote.state().live?.status === "recovering"}><p role="status" class="evidence-caution">Reconnecting · showing the last recorded evidence.</p></Show>
      <div class="evidence-desk__readings">
        <Show when={item()} keyed>{entry => <EvidenceReading desk={desk} item={entry} label={other() ? "Selected" : entry.node.check ? "Test run" : entry.node.kind} stale={!desk.current(entry)} />}</Show>
        <Show when={other()} keyed>{entry => <EvidenceReading desk={desk} item={entry} label="Comparison" stale={!desk.current(entry)} />}</Show>
      </div>
      <div class="evidence-actions">
        <Show when={!other() && desk.previous()}>{before => <button type="button" class="button button--secondary button--small" aria-label="Compare prior success" onClick={() => compare(before())}><Icon name="diff" size={16} />Compare prior success</button>}</Show>
        <button type="button" class={action} aria-expanded={choosing()} onClick={() => choose(!choosing())}>{other() ? "Change comparison" : "Choose comparison"}</button>
        <Show when={other()}><button type="button" class={action} onClick={() => compare()}>Clear comparison</button></Show>
      </div>
      <Show when={choosing()}><div class="evidence-picker">
        <input class="input" type="search" value={query()} aria-label="Filter comparisons" placeholder="Filter comparisons" onInput={event => search(event.currentTarget.value)} />
        <For each={candidates()} fallback={<p>No matching records in loaded history.</p>}>{candidate =>
          <button type="button" class={action} onClick={() => compare(candidate)}>
            <span>{title(candidate)} · {stateWord(candidate)}</span><span>{stamp(candidate)} · {candidate.preview ?? candidate.node.summary}</span>
          </button>}
        </For>
      </div></Show>
      <For each={pair().filter(entry => entry.files.length)}>{entry => <section class="evidence-linked">
        <h4 class="evidence-kicker">{other() ? entry === item() ? "Selected · " : "Comparison · " : ""}Changes recorded with this message</h4>
        <For each={entry.files}>{file => file.unavailable || !file.diff ? <p>{file.path} · Diff unavailable</p> : <EvidenceSource kind="diff" path={file.path} text={file.diff}
          initialLine={desk.marked(entry).pick?.file === file.path ? desk.marked(entry).pick?.line : undefined}
          lineActive={desk.marked(entry).pick?.file === file.path}
          onLine={line => desk.mark(entry, { componentID: line ? undefined : entry.pick?.componentID, file: line ? file.path : undefined, line })} />}</For>
      </section>}</For>
      <Show when={desk.notice()}><p role="status" class="evidence-caution">{desk.notice()}</p></Show>
    </div>
    <footer class="evidence-actions">
      <Show when={marked().some(entry => entry.pick?.line || entry.pick?.rows?.length)}><span class="evidence-selection" role="status">{marked().map(entry => evidenceReference(entry)?.label).join(" / ")}</span></Show>
      <Show when={selection().origin}><button type="button" class={action} onClick={desk.back}><Icon name="arrow-left" size={16} />Back to Board</button></Show>
      <button type="button" class={action} disabled={stale()} aria-label={desk.timeline() ? "Inspect in Focus" : "Locate in Timeline"} onClick={() => {
        if (desk.timeline()) return desk.focus(item())
        const event = historyKey(item().node)
        desk.locate(props.phone)
        if (props.phone) {
          queueMicrotask(() => document.querySelector<HTMLElement>(`.swimlanes__card[data-event-key="${CSS.escape(event)}"]`)?.focus({ preventScroll: true }))
        }
      }}><Icon name={desk.timeline() ? "chat" : "git-branch"} size={16} />{desk.timeline() ? "Focus" : "Timeline"}</button>
      <Show when={remote.state().selectedSessionInfo?.parentID === undefined && attachable()}><button type="button" class="button button--small button--secondary" aria-label={other() ? "Attach both" : "Attach reference"} onClick={attach}><Icon name="paperclip" size={16} />{other() ? "Attach both" : "Attach reference"}</button></Show>
    </footer>
  </section>
  return <Show when={props.phone} fallback={contents()}><Modal class="overlay--sheet evidence-sheet" label={other() ? "Compare attempts" : "Inspect evidence"} returnFocus={returnTo()} onClose={desk.close}>{contents()}</Modal></Show>
}

export function EvidenceTray(props: { readonly desk: EvidenceContextValue }) {
  const desk = props.desk
  return <><Show when={desk.notice()}><p class="evidence-caution" role="status">{desk.notice()}</p></Show><For each={desk.attached()}>{item => {
    const label = [stateWord(item), evidenceReference(item)?.label ?? title(item), stamp(item)].filter(Boolean).join(" · ")
    return <div class="composer__attachment evidence-ref" data-state={item.node.state} data-evidence-ref={item.node.id} data-stale={!desk.current(item) ? "" : undefined}>
      <button class="evidence-ref__review" type="button" aria-label={`Review ${label}`} onClick={() => desk.inspect(item)}><Icon name="bookmark" size={16} /><span>{label}</span></button>
      <Show when={!desk.current(item)}><span role="status">Stale · remove to send</span></Show>
      <button type="button" aria-label={`Remove ${label}`} onClick={event => {
        const input = event.currentTarget.form?.querySelector("textarea")
        desk.remove(item)
        input?.focus({ preventScroll: true })
      }}><Icon name="close" size={16} /></button>
    </div>
  }}</For></>
}
