import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, Show, Switch } from "solid-js"
import { recallDetails, recallNotice, recallNothingShown, recallSummary, type RecallEntry, type RecallItemDetail } from "../../../presentation/cue-recall"
import { contextWindowDisplay, modelLabel, type SessionView } from "../../../projection"
import { buildContextCategories, buildContextTurns, compactTokens, originalHistory, type ContextCategoryGroup } from "../../focus-context-model"
import type { PhoneID, PhoneProps } from "../contract"
import { PhoneButton, PhoneNotice, PhoneRing, PhoneRow, PhoneSection } from "../controls"
import { PageList } from "./paging"
import { dateLabel, NeedChat, Search, SignalPlot, useDetail } from "./shared"
import { selectedTeam } from "./team"

type Page = { phone: PhoneProps; detail: ReturnType<typeof useDetail>; view: () => SessionView }
const destinations: Record<ContextCategoryGroup["id"], { id: PhoneID; title: string }> = {
  conversation: { id: "timeline", title: "Timeline" }, tools: { id: "tool", title: "Tool details" },
  instructions: { id: "sessionSkills", title: "Session skills" }, files: { id: "files", title: "Files & artifacts" }, memory: { id: "recall", title: "Cue & Recall" },
}

function Window(props: Page) {
  const view = props.view
  const model = createMemo(() => props.phone.binding?.selected() ?? view().model ?? props.detail.session()?.model)
  const used = createMemo(() => contextWindowDisplay(view(), model()))
  const history = createMemo(() => buildContextTurns(view().contextHistory ?? [], view().compactionHistory))
  const last = () => view().contextHistory?.findLast(point => !point.compaction)
  const caption = () => {
    const item = model()
    if (item && last()?.unlimited && last()?.model === `${item.providerID}/${item.id}`) return "Unlimited context"
    return view().contextWindow ? "No current measurement for this model" : "Context not reported"
  }
  const metrics = createMemo(() => {
    const breakdown = used() && view().contextWindow?.breakdown
    const goal = view().autonomy?.goal
    if (breakdown) return buildContextCategories(breakdown, view().messages, goal?.text, view().recall, goal?.status)
    return undefined
  })
  const [open, expand] = createSignal<string>()
  const origin = () => ({ sessionID: view().id })
  const series = createMemo(() => history().turns.slice(-48))
  return <>
    <section class="pd-context" aria-label="Model context budget">
      <Show when={used()} fallback={<div class="pd-gap">{caption()}</div>}>{value => <>
        <PhoneRing value={Math.min(1, value().fraction)} radius={43} label={`${value().usedPercent}% used`}/>
        <div><strong>{value().usedTokens} tokens</strong><p>{compactTokens(Math.max(0, view().contextWindow!.limit - view().contextWindow!.used))} free</p></div>
      </>}</Show>
      <Show when={metrics()?.total}><div class="pd-segments" aria-label="Reported token categories">
        <For each={metrics()?.categories.filter(row => row.tokens !== undefined && row.tokens > 0)}>{row => <span title={`${row.label} · ${row.tokens}`} style={{flex: String(row.tokens)}}/>}</For>
      </div></Show>
    </section>
    <p class="pd-prose">{modelLabel(model()) ?? "Model not reported"} · {used()?.tokens ?? caption()}</p>
    <Show when={used()?.provenance}>{text => <p class="pd-detail">{text()}</p>}</Show>
    <Show when={last()?.at}>{at => <p class="pd-detail">Last report · {dateLabel(at())}</p>}</Show>
    <For each={metrics()?.categories} fallback={<PhoneNotice>There’s no token breakdown for this model yet.</PhoneNotice>}>{row => <>
      <PhoneRow title={row.label} value={row.tokens === undefined ? "Not separated" : `${row.estimated ? "~" : ""}${row.tokens.toLocaleString()}`} icon="run" tone="info" onClick={() => expand(value => value === row.id ? undefined : row.id)}/>
      <Show when={open() === row.id}>
        <Show when={row.gapNote}><p class="pd-detail">{row.gapNote}</p></Show>
        <For each={row.children}>{child => <p class="pd-fact">{child.label} · {child.tokens !== undefined ? `${child.estimated ? "~" : ""}${child.tokens.toLocaleString()} tokens` : "Not separated"}<Show when={child.gapNote}><span class="pd-detail"> · {child.gapNote}</span></Show></p>}</For>
        <PhoneRow title={destinations[row.id].title} icon="arrow-right" onClick={() => props.phone.go(destinations[row.id].id, origin())}/>
      </Show>
    </>}</For>
    <Show when={series().length}><PhoneSection title="Recent measurements"/>
      <div class="pd-sample"><SignalPlot label="Context history" values={series().map(item => item.isCompaction ? undefined : item.used)} format={(value, index) => `${dateLabel(series()[index]?.at)} · ${value.toLocaleString()} tokens`}/></div>
      <PageList size={5} items={series().toReversed()}>{item => <PhoneRow title={item.isCompaction ? "Background summary" : dateLabel(item.at)} detail={item.model} value={item.used === undefined ? "No token count" : `${item.used.toLocaleString()} tokens`}/>}</PageList>
    </Show>
    <PhoneRow title="Session memory" icon="bookmark" tone="note" onClick={() => props.phone.go("memory", origin())}/>
    <PhoneRow title="Usage" icon="usage" tone="info" onClick={() => props.phone.go("usage")}/>
    <Show when={selectedTeam(props.detail)?.tasks.length}><PhoneSection title="Child Sessions"/>
      <PageList items={selectedTeam(props.detail)?.tasks ?? []}>{task => <PhoneRow title={task.description} icon="team" detail={task.sessionID} value="Open chat" onClick={() => props.phone.openSession(task.sessionID)}/>}</PageList>
    </Show>
  </>
}

function RecallItem(props: { item: RecallItemDetail }) {
  return <article class="pd-fact" data-note>
    <strong>{props.item.title}</strong>
    <For each={props.item.rows}>{row => <p>{row.label} · {row.value}</p>}</For>
  </article>
}

function Receipt(props: { entry: RecallEntry }) {
  const info = createMemo(() => recallDetails(props.entry))
  const heading = createMemo(() => recallSummary(props.entry))
  return <>
    <article class="pd-fact" data-note>
      <strong>{heading().title}</strong>
      <p>{heading().meta} · {dateLabel(props.entry.created)}</p>
      <For each={info().header}>{row => <p>{row.label} · {row.value}</p>}</For>
      <p>{info().counts.injected} delivered · {info().counts.selected} selected · {info().counts.candidates} {info().counts.candidates === 1 ? "candidate" : "candidates"}</p>
    </article>
    <PageList items={info().items}>{item => <RecallItem item={item}/>}</PageList>
    <Show when={info().withheld.length}><PhoneSection title="Not included"/><PageList items={info().withheld}>{item => <RecallItem item={item}/>}</PageList></Show>
  </>
}

function Recall(props: Page) {
  const [query, search] = createSignal("")
  const state = () => props.view().recall
  const notice = createMemo(() => { const data = state(); return data ? recallNotice(data) : "No recall history was reported for this Session." })
  const items = createMemo(() => {
    const term = query().trim().toLowerCase()
    return (state()?.entries ?? []).filter(entry => !term || entry.cue?.subject?.toLowerCase().includes(term) || entry.items.some(row => row.id.toLowerCase().includes(term)) || entry.trigger.toLowerCase().includes(term)).toReversed()
  })
  return <>
    <Search label="Filter recall receipts" value={query()} onChange={search}/>
    <Show when={notice()}>{word => <PhoneNotice error={!!state()?.olderMissing}>{word()}</PhoneNotice>}</Show>
    <PageList items={items()} fallback={!notice() && <PhoneNotice>{query() ? "No matching receipts." : "No receipts recorded."}</PhoneNotice>}>{entry => {
      const label = recallSummary(entry)
      return <button class="pd-fact pd-receipt" type="button" onClick={() => props.phone.go("memory", { sessionID: props.view().id, itemID: entry.key, revision: entry.id })}>
        <strong><time>{label.elapsed}</time>{label.title}</strong>
        {recallNothingShown(entry) ?? `${entry.outcome} · ${label.tokens}`}
        <span class="pd-detail"> · {dateLabel(entry.created)}</span>
      </button>
    }}</PageList>
    <PhoneRow title="Permission check" value="History" icon="shield" onClick={() => props.phone.go("decisions", { sessionID: props.view().id })}/>
  </>
}

function Memory(props: Page) {
  const view = props.view
  const receipt = createMemo(() => view().recall?.entries.find(item => item.key === props.phone.target.itemID && item.id === props.phone.target.revision && view().id === props.phone.target.sessionID))
  const target = () => ({ sessionID: view().id })
  return <>
    <Show when={props.phone.target.itemID}><Show when={receipt()} fallback={<PhoneNotice error>This recall record is no longer available. Choose a current receipt.</PhoneNotice>}>{entry => <Receipt entry={entry()}/>}</Show></Show>
    <PhoneRow title="Recent exchange" value="Timeline" icon="history" onClick={() => props.phone.go("timeline", target())}/>
    <PhoneRow title="Repository memory" detail="Read what this Session received and why" value={view().recall ? `${view().recall!.entries.length} receipts` : "No receipt data"} icon="bookmark" tone="note" onClick={() => props.phone.go("recall", target())}/>
    <PhoneRow title="Session summary" value="Inspect" icon="file-text" onClick={() => props.phone.go("summary", target())}/>
    <PhoneRow title="Session skills" icon="sparkles" onClick={() => props.phone.go("sessionSkills", target())}/>
    <PhoneRow title="Context window" icon="usage" tone="info" onClick={() => props.phone.go("context", target())}/>
    <p class="pd-prose">Receipts show what the machine recalled. Browsing here doesn’t search or update stored knowledge.</p>
  </>
}

function Summary(props: Page) {
  const store = props.detail.remote.store
  const view = props.view
  const ready = createMemo(() => props.detail.current() && view().watermark !== undefined ? view().id : undefined)
  const [reading, setReading] = createSignal(false)
  createEffect(on(ready, id => {
    if (!id) return
    let active = true
    setReading(true)
    void store.loadCompactions().finally(() => { if (active) setReading(false) })
    onCleanup(() => { active = false; setReading(false) })
  }))
  const latest = () => view().compactionHistory
  const browse = () => view().compactionBrowse
  const history = () => browse()?.page ?? latest()
  const original = () => latest()?.original
  const selected = createMemo(() => view().messages.flatMap(message => message.kind === "compaction" && message.status === "completed" && message.summary ? [message] : []).at(-1))
  const owner = () => ({ sessionID: view().id })
  return <div aria-busy={reading() || browse()?.read === "loading"}>
    <Show when={selected()} fallback={<PhoneNotice>No completed summary in the loaded messages. The original conversation stays in the chat.</PhoneNotice>}>{message => <article class="pd-fact"><strong>Last recorded summary · {dateLabel(message().created)}</strong>{message().summary}</article>}</Show>
    <PhoneRow title="Current objective" detail={view().autonomy?.goal?.text} value={view().autonomy?.goal?.status ?? "Not set"} icon="target" onClick={() => props.phone.go("goal", owner())}/>
    <PhoneRow title="Open evidence" icon="file" onClick={() => props.phone.go("artifacts", owner())}/>
    <PhoneRow title="Return to chat" icon="chat" onClick={() => props.phone.openSession(view().id)}/>
    <Show when={original()}>{info => <p class="pd-prose">{originalHistory(info())}</p>}</Show>
    <PhoneSection title="Background compaction"/>
    <Show when={history()} fallback={<PhoneNotice>{reading() ? "Reading compaction history…" : "Compaction history has not been reported."}</PhoneNotice>}>{report => <>
      <p class="pd-prose">{report().completedCount} completed · {report().totalSavedTokens.toLocaleString()} tokens saved</p>
      <PageList items={report().data.toReversed()}>{item => <article class="pd-fact"><strong>{item.trigger} · {item.status}</strong>{dateLabel(item.created)}{item.code ? ` · ${item.code}` : ""}<Show when={item.metrics}>{data => <p>{data().inputTokens.toLocaleString()} input · {data().retainedTokens.toLocaleString()} retained · {data().excludedMessages} excluded from the model input</p>}</Show></article>}</PageList>
      <Show when={browse()?.read === "failed"}><PhoneNotice error>The history page could not be read. Retry the same direction.</PhoneNotice></Show>
      <Show when={report().older || browse()?.places.length}><div class="pd-actions">
        <PhoneButton tone="secondary" disabled={!ready() || !browse()?.places.length || browse()?.read === "loading"} onClick={() => void store.stepCompactions("newer")}>Newer</PhoneButton>
        <PhoneButton tone="secondary" disabled={!ready() || !report().older || browse()?.read === "loading"} onClick={() => void store.stepCompactions("older")}>Older</PhoneButton>
      </div></Show>
    </>}</Show>
  </div>
}

export function Context(props: PhoneProps) {
  const detail = useDetail(props)
  return <Show when={detail.view()} fallback={<NeedChat phone={props}/>}>{view => <>
    <Show when={!detail.current()}><PhoneNotice>Showing the last confirmed Session data. Reconnect to see updates.</PhoneNotice></Show>
    <Switch>
      <Match when={props.id === "context"}><Window phone={props} detail={detail} view={view}/></Match>
      <Match when={props.id === "recall"}><Recall phone={props} detail={detail} view={view}/></Match>
      <Match when={props.id === "memory"}><Memory phone={props} detail={detail} view={view}/></Match>
      <Match when={props.id === "summary"}><Summary phone={props} detail={detail} view={view}/></Match>
    </Switch>
  </>}</Show>
}
