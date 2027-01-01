import { composition, type Component } from "@ycoding-ai/remote/atelier"
import { createMemo, createSignal, For, Show } from "solid-js"
import { toolInputDisplay, toolStatusLabel } from "../../conversation"
import { EvidenceReading } from "../../evidence-desk"
import { evidenceAt, evidenceReference, priorSuccess, resultComponent, type EvidenceItem } from "../../evidence-model"
import { EvidenceSource } from "../../evidence-source"
import { shellExecution } from "../../team-model"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import type { PhoneProps } from "../contract"
import { toolChanges } from "./changes"
import { Code, dateLabel, NeedChat, Search, useDetail } from "./shared"
import { selectedTeam } from "./team"

const rowIdentity = (item: EvidenceItem) => JSON.stringify([item.node.messageID, item.node.id])

function toTsv(item: Component) {
  const quote = (text: string) => /[\t\r\n"]/u.test(text) ? `"${text.replaceAll('"', '""')}"` : text
  return [item.columns, ...item.rows].map(row => row.map(quote).join("\t")).join("\n")
}

function Attempts(props: { phone: PhoneProps; items: readonly EvidenceItem[] }) {
  const phone = props.phone
  const [term, search] = createSignal("")
  const [start, setStart] = createSignal(0)
  const filtered = createMemo(() => {
    const words = term().trim().toLowerCase()
    return props.items.filter(item => phone.id === "answer" ? item.answer?.text.includes("```ycoding-ui") : item.tool || item.shell).filter(item =>
      !words || `${item.node.label} ${item.node.summary ?? ""} ${item.tool?.name ?? ""} ${item.tool?.callID ?? ""} ${item.preview ?? ""}`.toLowerCase().includes(words)).toReversed()
  })
  const rows = createMemo(() => new Map(filtered().slice(start(), start() + 40).map(item => [rowIdentity(item), item])))
  return <>
    <Search label={phone.id === "answer" ? "Find an interactive reply" : "Find a tool call"} value={term()} onChange={value => { search(value); setStart(0) }}/>
    <For each={[...rows().keys()]} fallback={<PhoneNotice>{term() ? "No matching attempts." : phone.id === "answer" ? "No interactive answers in the loaded history." : "No recorded tool calls in the loaded history."}</PhoneNotice>}>{key => {
      const item = () => rows().get(key)!
      return <div data-message-id={item().node.messageID} data-call-id={item().tool?.callID}>
        <PhoneRow title={item().node.label} value={item().status} detail={item().preview || item().node.summary || dateLabel(item().started)} icon="code" tone="tool" onClick={() => {
          const row = item()
          phone.go(phone.id, { sessionID: row.session, messageID: row.node.messageID, itemID: row.node.id, callID: row.tool?.callID, revision: row.epoch })
        }}/>
      </div>
    }}</For>
    <Show when={start() || filtered().length > 40}><div class="pd-actions"><PhoneButton tone="secondary" disabled={!start()} onClick={() => setStart(i => i - 40)}>Newer</PhoneButton><PhoneButton tone="secondary" disabled={start() + 40 >= filtered().length} onClick={() => setStart(i => i + 40)}>Older</PhoneButton></div></Show>
    <PhoneRow title="Timeline" icon="history" onClick={() => phone.go("timeline", { sessionID: phone.target.sessionID })}/>
    <PhoneRow title="Files & artifacts" icon="folder" onClick={() => phone.go("files", { sessionID: phone.target.sessionID })}/>
  </>
}

function Reading(props: { phone: PhoneProps; item: EvidenceItem; events: () => readonly EvidenceItem[] }) {
  const phone = props.phone
  const detail = useDetail(phone)
  const desk = phone.reader.evidence
  const event = props.item
  const origin = { sessionID: event.session, messageID: event.node.messageID, callID: event.tool?.callID, itemID: event.node.id }
  const held = () => desk.selected()
  const matches = () => {
    const selected = held()?.item
    return selected && rowIdentity(event) === rowIdentity(selected) && event.session === selected.session && selected.epoch === event.epoch ? selected : undefined
  }
  const item = () => matches() ?? event
  const other = () => matches() && held()?.other
  const attempts = () => [item(), ...other() ? [other()!] : []]
  const selected = createMemo(() => attempts().map(desk.marked))
  const prior = createMemo(() => priorSuccess(props.events(), item()))
  const stale = () => !detail.current() || attempts().some(entry => !desk.current(entry))
  const component = createMemo(() => resultComponent(item()))
  const parts = createMemo(() => item().answer ? composition(item().answer!.text) : undefined)
  const [showInput, setInput] = createSignal(false)
  const [showOutput, setOutput] = createSignal(false)
  const [choose, setChoose] = createSignal(false)
  const [query, setQuery] = createSignal("")
  const candidates = createMemo(() => props.events().filter(entry => rowIdentity(entry) !== rowIdentity(item()) && entry.node.kind === item().node.kind && entry.terminal === item().terminal && `${entry.node.label} ${entry.preview ?? ""}`.toLowerCase().includes(query().trim().toLowerCase())).slice(-40).toReversed())
  const commands = () => event.tool ? toolInputDisplay(event.tool) : event.shell?.command
  const inspect = () => {
    if (!matches()) desk.inspect(item())
    desk.close()
  }
  const compare = (entry?: EvidenceItem) => {
    if (entry && (!desk.current(entry) || !desk.current(item()))) return
    inspect()
    desk.compare(entry)
    setChoose(false)
  }
  const shell = () => selectedTeam(detail)?.shells.find(row => row.ownerID === event.session && row.id === event.shellID)
  const attach = () => {
    if (stale()) return
    const items = selected()
    if (!desk.attach(items)) return phone.notify(desk.notice() ?? "The selection changed. Choose the recorded attempt again.", true)
    phone.notify(items.length === 1 ? "Reference attached to your draft." : "Both attempts attached to your draft.")
    phone.openSession(event.session)
  }
  const files = createMemo(() => {
    const view = detail.view()
    const current = item()
    return view && desk.current(current) ? toolChanges(current, view, view.capturedChanges, detail.state().history?.gap?.after) : []
  })
  const marked = {
    marked: desk.marked,
    mark: (entry: EvidenceItem, selection: Parameters<typeof desk.mark>[1]) => {
      if (!desk.current(entry)) return
      inspect()
      desk.mark(entry, selection)
    },
  }
  return <div data-message-id={event.node.messageID} data-call-id={event.tool?.callID}>
    <Show when={event.tool || event.shell}>
      <Code title={event.preview || event.node.label} text={event.error ?? event.output?.slice(0, 8192) ?? event.node.summary ?? "No recorded output."}/>
      <p class="pd-prose">{event.tool ? toolStatusLabel(event.tool) : event.status} · {dateLabel(event.started)}{event.exit !== undefined ? ` · Exit ${event.exit}` : ""}</p>
      <PhoneRow title="Input" icon="terminal" value={showInput() ? "Hide" : "Request"} disabled={commands() === undefined} onClick={() => setInput(open => !open)}/>
      <Show when={showInput()}><Code title="Recorded input" text={commands() ?? ""}/></Show>
      <PhoneRow title="Output" icon="code" value={showOutput() ? "Hide" : "Response"} disabled={event.output === undefined} onClick={() => setOutput(open => !open)}/>
      <Show when={showOutput()}><div class="pd-embed"><EvidenceSource text={event.output ?? ""} kind="terminal"/></div></Show>
      <Show when={shell()}>{job => <PhoneRow title="Shell output" value={job().id} icon="terminal" tone="tool" onClick={() => phone.go("shell", { sessionID: event.session, itemID: event.session, shellID: job().id, revision: shellExecution(job()) })}/>}</Show>
      <Show when={event.shellID && event.notice}><PhoneRow title="Read next output page" icon="arrow-down" disabled={!detail.current()} onClick={() => void detail.remote.store.loadShellOutputPage(event.shellID!)}/></Show>
    </Show>
    <Show when={parts()?.components.length}><PhoneSection title="Model composition"/>
      <For each={parts()?.components}>{part => <PhoneRow title={part.title} value={part.kind} icon="layers" disabled={stale()} onClick={() => {
        const answer = event.answer
        if (!answer || stale()) return
        desk.openComponent(answer.messageID, answer.ordinal, part)
        desk.close()
      }}/>}</For>
    </Show>
    <Show when={parts()?.issue}>{issue => <PhoneNotice error>{issue()}</PhoneNotice>}</Show>
    <div class="pd-embed"><For each={attempts()}>{(entry, index) => <EvidenceReading desk={marked} item={entry} label={index() ? "Comparison" : entry.answer ? "Model reply" : "Recorded tool"} stale={!desk.current(entry)}/>}</For></div>
    <Show when={component()?.rows.length}><PhoneRow title="Copy table" icon="copy" value="TSV" onClick={() => void detail.copy(toTsv(component()!))}/></Show>
    <Show when={component()?.text}>{code => <PhoneRow title={component()?.kind === "code" ? "Copy code" : "Copy result"} icon="copy" onClick={() => void detail.copy(code())}/>}</Show>
    <For each={files()}>{change => <div data-file={change.file.path} data-revision={change.target.revision}>
      <PhoneRow title="Source file" icon="file" detail={change.file.path} value="Open" onClick={() => phone.go("diff", change.target)}/>
    </div>}</For>
    <Show when={!files().length}><PhoneRow title="Session files" icon="folder" onClick={() => phone.go("files", { sessionID: event.session })}/></Show>
    <Show when={other()} fallback={<>
      <Show when={prior()}>{previous => <PhoneRow title="Compare prior success" icon="diff" disabled={stale()} onClick={() => compare(previous())}/>}</Show>
      <PhoneRow title="Compare another attempt" icon="history" disabled={stale()} onClick={() => setChoose(shown => !shown)}/>
    </>}><PhoneRow title="Close comparison" icon="close" onClick={() => compare()}/></Show>
    <Show when={choose()}><Search label="Search attempts" value={query()} onChange={setQuery}/>
      <For each={candidates()} fallback={<PhoneNotice>No matching attempts in the loaded history.</PhoneNotice>}>{row => <PhoneRow title={row.node.label} value={row.status} detail={dateLabel(row.started)} onClick={() => compare(row)}/>}</For>
    </Show>
    <Show when={stale()}><PhoneNotice error>This attempt changed or is no longer current. Reopen it before attaching.</PhoneNotice></Show>
    <PhoneButton disabled={stale() || !selected().every(entry => evidenceReference(entry) !== undefined)} onClick={attach}>{other() ? "Attach both" : "Attach evidence"}</PhoneButton>
    <For each={desk.attached().filter(entry => rowIdentity(entry) === rowIdentity(item()) || other() && rowIdentity(entry) === rowIdentity(other()!))}>{entry => <PhoneRow title="Remove reference" detail={entry.node.label} icon="minus" onClick={() => desk.remove(entry)}/>}</For>
    <PhoneRow title="Locate in Timeline" icon="history" onClick={() => { if (!stale()) inspect(); phone.go("timeline", origin) }}/>
    <PhoneRow title="Return to source" icon="chat" onClick={() => phone.openSession(event.session, event.node.messageID, event.tool?.callID)}/>
    <PhoneRow title="Browse attempts" icon="list" onClick={() => phone.go(phone.id, { sessionID: event.session })}/>
  </div>
}

export function Evidence(props: PhoneProps) {
  const detail = useDetail(props)
  const events = createMemo(() => detail.view() ? props.reader.evidence.events().filter(item => !item.shortened) : [])
  const selected = createMemo(() => {
    const target = props.target
    if (!target.messageID || !target.sessionID || target.sessionID !== detail.view()?.id) return undefined
    const id = target.itemID ?? (target.callID ? `tool:${target.callID}` : undefined)
    if (!id) return undefined
    const row = evidenceAt(events(), id, target.messageID)
    if (!row || target.callID && target.callID !== row.tool?.callID || target.revision && target.revision !== row.epoch) return undefined
    if (props.id === "answer" ? !row.answer : !row.tool && !row.shell) return undefined
    return row
  })
  return <Show when={detail.view()} fallback={<NeedChat phone={props} reason={props.id === "answer" ? "Choose the chat containing the reply or interactive table." : "Open a chat to inspect a recorded tool call."}/> }>
    <Show when={selected()} fallback={<>
      <Show when={props.target.messageID}><PhoneNotice>This attempt isn’t available in the current slice. Open its original message first.</PhoneNotice><PhoneRow title="Open original message" icon="chat" onClick={() => props.openSession(detail.session()!.id, props.target.messageID, props.target.callID)}/></Show>
      <Attempts phone={props} items={events()}/>
    </>}>{entry => <Reading phone={props} item={entry()} events={events}/>}</Show>
  </Show>
}
