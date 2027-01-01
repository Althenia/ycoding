import { remoteSessionActionEligibilityReason, validSessionForkMessageID } from "@ycoding-ai/remote"
import { commandPreview, composition } from "@ycoding-ai/remote/atelier"
import { marked, type Tokens } from "marked"
import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, Show, Switch, type JSX } from "solid-js"
import { nextApprovalMode, nextExecutionMode } from "../../autonomy"
import { modelDisplayLabel, modelDisplayName } from "../../catalog"
import { keepAwakeView } from "../../keep-awake"
import { boardLive } from "../../live-control"
import { contextWindowDisplay, formatPartDuration, generationSpeedDisplay, visibleTranscriptMessages, type RemoteMessageView } from "../../projection"
import { keepAwakeState } from "../../queries"
import { createRemoteQuery } from "../../query"
import type { HistoryFind } from "../../store"
import { liveCauseText } from "../../view-model"
import { boardGates } from "../board-gates"
import { boardLayout, sessionChanges, type CanvasSheet } from "../board-model"
import { effortLabel, modelSelection, nextMessageModel, sameModel } from "../composer-logic"
import { findNotice } from "../conversation-find"
import { evidenceAt } from "../evidence-model"
import { computePatchHash } from "../focus-changes"
import { promptUnits, responseReason } from "../prompt-units"
import { GoalProgress, useAutonomyControls, useGoalStatus } from "../status-bar"
import { activityDescription, footerStatus } from "../status-footer-model"
import { isManagedSubagent, shellExecution, taskExecution, taskStateLabel, teamInventoryCount, usageSlots } from "../team-model"
import { historyKey, historyMatches, relativeStamp, type TimelineNode } from "../timeline-model"
import { PhoneButton, PhoneIcon, PhoneNotice, PhoneRow, PhoneSection, type PhoneTone } from "./controls"
import type { PanelProps } from "./desk"
import { undoPromptID } from "./details/changes"
import { PendingRows, phoneDecisions } from "./details/decisions"
import { PageList } from "./details/paging"
import { dateLabel, NeedChat, Pick, Search, useDetail } from "./details/shared"
import { ForegroundStop } from "./details/stop"
import { selectedTeam, ShellRows } from "./details/team"
import { MessageChoices } from "./message-actions"
import { visibleMessageText } from "./sessions"
import { Earlier, Focus, Trace } from "./transcript"

const tone = (status: string): PhoneTone => ["failed", "lost", "timeout", "memory-limit"].includes(status) ? "danger"
  : ["waiting", "blocked"].includes(status) ? "warning" : ["completed", "done"].includes(status) ? "success"
    : ["running", "starting"].includes(status) ? "info" : "muted"
const label = (value: string) => value.slice(0, 1).toUpperCase() + value.slice(1)
const filters = [{ id: "all", label: "All events" }, { id: "checks", label: "Checks" }, { id: "failed", label: "Failed" }, { id: "changes", label: "Changes" }] as const

function EventCard(props: {
  readonly title: string
  readonly status: string
  readonly detail?: string
  readonly tone: PhoneTone
  readonly selected?: boolean
  readonly attempt?: { readonly eventID: string; readonly messageID: string }
  readonly onClick: () => void
}) {
  return <button type="button" class="phone-event" data-attempt={props.attempt?.eventID} data-attempt-message={props.attempt?.messageID}
    aria-haspopup={props.attempt ? "dialog" : undefined} data-tone={props.tone} aria-label={props.title} aria-description={[props.status, props.detail].filter(Boolean).join(" · ")} aria-current={props.selected || undefined} onClick={props.onClick}>
    <span>{props.status}</span><strong>{props.title}</strong><PhoneIcon name="chevron-right" size={17}/>
    <Show when={props.detail}><small>{props.detail}</small></Show>
  </button>
}

function Timeline(props: PanelProps) {
  const desk = props.desk
  const reader = props.reader
  const history = reader.history
  const source = () => desk.view()!.id
  const events = reader.events
  const choices = createMemo(() => events().flatMap((row, i) => row.kind === "gate" ? [] : [{ id: historyKey(row), label: `${i + 1} · ${row.label.slice(0, 90)}` }]))
  const target = () => props.target
  const linked = createMemo(() => {
    const wanted = target()
    if (!wanted.messageID) {
      const current = reader.evidence.inspecting()?.item
      return current && reader.evidence.current(current) ? historyKey(current.node) : undefined
    }
    if (wanted.sessionID !== source()) return undefined
    const ids = events().filter(row => row.messageID === wanted.messageID && (!wanted.itemID || row.id === wanted.itemID) && (!wanted.callID || row.id === `tool:${wanted.callID}`))
    return ids[0] && historyKey(ids[0])
  })
  const range = createMemo(() => {
    const selected = history.current()
    if (selected?.expanded) return historyMatches(events(), selected)
    return { events: events(), error: undefined }
  })
  const rows = createMemo(() => new Map(range().events.map(node => [historyKey(node), node])))
  const [selected, select] = desk.nav.value("selectedEvent")
  const [query, search] = desk.nav.value("timelineFilter")
  const keys = createMemo(() => [...rows()].flatMap(([key, node]) => `${node.label} ${node.summary ?? ""} ${node.state} ${node.kind}`.toLowerCase().includes(query().trim().toLowerCase()) ? [key] : []))
  const open = (node: TimelineNode) => {
    const id = historyKey(node)
    if (!rows().has(id)) return
    select(id)
    reader.select(id)
    const sessionID = source()
    const row = evidenceAt(reader.evidence.events(), node.id, node.messageID)
    const origin = { sessionID, messageID: node.messageID, itemID: node.id, revision: desk.view()?.sourceEpoch }
    if (row?.shortened) return props.openSession(sessionID, node.messageID)
    if (row?.terminal) return reader.evidence.inspect(row)
    if (node.kind === "tool" && row?.tool) return props.go("tool", { ...origin, callID: row.tool.callID })
    if (node.kind === "reply" && row?.answer) return props.go("answer", origin)
    if (node.kind === "artifact" && row) {
      const matches = desk.view()?.capturedChanges?.filter(item => item.placementMessageID === node.messageID)
      const file = matches?.find((_, index) => node.id === `artifact:${node.messageID}:${index}`)
      if (file) return props.go("diff", { ...origin, file: file.path, revision: computePatchHash(file) })
    }
    if (node.sessionID && node.sessionID !== sessionID) {
      const task = desk.state().team?.tasks.find(item => item.sessionID === node.sessionID)
      if (task) return props.go("agent", { ...origin, taskID: task.sessionID, revision: taskExecution(task) })
      return props.openSession(node.sessionID)
    }
    props.openSession(sessionID, node.messageID ?? node.unitID)
  }
  let list: HTMLOListElement | undefined
  let located = false
  createEffect(on(linked, key => {
    if (!key || located || desk.nav.page().top) return
    const frame = requestAnimationFrame(() => {
      const button = list?.querySelector<HTMLButtonElement>(`[data-event-key="${CSS.escape(key)}"] button`)
      if (!button?.isConnected) return
      button.scrollIntoView({ block: "center", behavior: "instant" })
      button.focus({ preventScroll: true })
      located = true
    })
    onCleanup(() => cancelAnimationFrame(frame))
  }))
  const gates = () => props.reader.decisions()
  return <>
    <Earlier desk={desk}/>
    <Show when={choices().length}>
      <Search label="Find an event" value={query()} onChange={search}/>
      <PhoneRow title={history.current()?.expanded ? "Return to live" : "Timeline history"} icon="history" onClick={() => history.current()?.expanded ? history.reset() : history.toggle(events())}/>
      <Show when={history.current()?.expanded && history.current()}>{current => <>
        <Pick title="From event" options={choices()} value={current().from} onChange={from => history.update({ from })}/>
        <Pick title="Through event" options={choices()} value={current().through} onChange={through => history.update({ through })}/>
        <Pick title="Filter" options={filters} value={current().filter} onChange={filter => history.update({ filter })}/>
      </>}</Show>
    </Show>
    <Show when={target().messageID && (!linked() || !keys().includes(linked()!))}><PhoneNotice>This event isn’t in the visible range.</PhoneNotice><PhoneRow title="Return to source" icon="chat" onClick={() => props.openSession(source(), target().messageID, target().callID)}/></Show>
    <ol class="phone-events" ref={list} aria-label="Timeline events">
      <For each={keys()} fallback={<PhoneNotice error={!!range().error}>{range().error ?? (events().length ? "No events match this selection." : "This chat has no recorded events yet.")}</PhoneNotice>}>{key => {
        const node = () => rows().get(key)!
        const stamp = () => node().timestamp !== undefined ? new Date(node().timestamp!).toLocaleTimeString(undefined, { timeStyle: "short" }) : node().at !== undefined ? relativeStamp(node().at!) : undefined
        const info = () => [stamp(), label(node().state), node().column ? `Lane ${node().column}` : undefined].filter(Boolean).join(" · ")
        return <li data-event-key={key} data-event-id={node().id} data-task-id={node().sessionID} data-message-id={node().messageID}>
          <Show when={node().kind === "gate"} fallback={<EventCard title={node().label} status={info()} detail={node().summary} selected={(selected() || linked()) === key} tone={tone(node().state)} onClick={() => open(node())}/>}>
            <PendingRows phone={props} items={gates().filter(item => item.key === node().gateKey)} sessionID={source()}/>
          </Show>
        </li>
      }}</For>
    </ol>
    <PhoneRow title="Board" icon="layers" onClick={() => props.go("board", { sessionID: source() })}/>
    <PhoneRow title="Focus" icon="chat" onClick={() => props.openSession(source())}/>
  </>
}

function Board(props: PanelProps) {
  const desk = props.desk
  const detail = useDetail(props)
  const team = createMemo(() => selectedTeam(detail))
  const decisions = props.reader.decisions
  const units = createMemo(() => promptUnits(desk.view()?.messages ?? [], desk.view()?.status, desk.view()?.lastError?.message))
  const changes = createMemo(() => sessionChanges((desk.view()?.capturedChanges ?? []).map(file => ({ placementMessageID: file.placementMessageID, files: file.files.length ? file.files : [file] })), desk.session()?.directory))
  const graph = createMemo(() => {
    const status = desk.state().interaction?.status
    return boardLayout({ units: units(), changes: changes(), tasks: team()?.tasks ?? [], olderHistory: !!desk.state().history?.before,
      rootSessionID: desk.owner(), gates: boardGates(decisions(), desk.owner()),
      live: status && typeof status !== "string" ? boardLive(status, desk.props.machine) : undefined })
  })
  const subject = () => ({ sessionID: desk.owner()! })
  const [selected, choose] = desk.nav.value("boardCard")
  const [filter, search] = desk.nav.value("boardQuery")
  const term = createMemo(() => filter().trim().toLowerCase())
  const match = (text: string) => text.toLowerCase().includes(term())
  const visible = createMemo(() => graph().groups.filter(group => !term() || [group.unit.prompt, group.unit.agent, group.unit.model, group.unit.final?.text, group.unit.partial?.text,
    ...group.lanes.flatMap(lane => lane.sheets.flatMap(sheet => sheet.kind === "subagent" ? [sheet.task.agent, sheet.task.description] : sheet.kind === "diff" ? sheet.files.map(file => file.path) : sheet.kind === "shell" ? sheet.shells.map(shell => shell.command) : sheet.kind === "gate" ? [sheet.gate.title] : []))].some(text => text && match(text))))
  const groups = createMemo(() => new Map(visible().map(group => [group.id, group])))
  const render = (item: () => CanvasSheet, unitID: string): JSX.Element => {
    const card = (title: () => string, status: () => string, state: () => PhoneTone, action: () => void, detail?: () => string | undefined) =>
      <EventCard title={title()} status={status()} detail={detail?.()} tone={state()} selected={selected() === item().id} onClick={() => { choose(item().id); action() }}/>
    const unit = () => groups().get(unitID)!.unit
    const start = () => unit().started
    const duration = () => start() !== undefined && unit().ended !== undefined && unit().ended! >= start()! ? formatPartDuration(unit().ended! - start()!) : undefined
    return <Switch>
      <Match when={item().kind === "prompt"}>{card(() => unit().prompt || (unit().promptID ? "Prompt" : "Continued work"), () => dateLabel(start()), () => "info", () => props.openSession(subject().sessionID, unit().promptID ?? unitID))}</Match>
      <Match when={item().kind === "agent"}>{card(() => unit().agent ?? "YCoding", () => [label(unit().status), duration()].filter(Boolean).join(" · "), () => tone(unit().status),
        () => props.go("timeline", { ...subject(), messageID: unit().final?.messageID ?? unit().partial?.messageID ?? unitID }), () => unit().error ?? unit().activity ?? (unit().shortened ? responseReason(unit()) : undefined) ?? `${unit().steps} steps · ${unit().tools} tool calls`)}</Match>
      <Match when={item().kind === "more" && item()}>{entry => card(() => "Other workers", () => { const value = entry(); return value.kind === "more" ? `${value.count} more` : "" }, () => "note", () => props.go("subagents", subject()))}</Match>
      <Match when={(() => { const value = item(); return value.kind === "subagent" ? value.task : undefined })()}>{task => card(() => task().agent ?? "Worker", () => label(task().state ?? "No recent status"), () => tone(task().state ?? ""), () => {
        const row = team()?.tasks.find(entry => entry.sessionID === task().sessionID)
        if (row) props.go("agent", { ...subject(), taskID: row.sessionID, revision: taskExecution(row) })
        else props.openSession(task().sessionID)
      }, () => task().description)}</Match>
      <Match when={(() => { const value = item(); return value.kind === "live" ? value.live : undefined })()}>{control => card(() => control().label, () => label(control().state), () => "note", () => props.go("control", subject()), () => control().machine)}</Match>
      <Match when={item().kind === "diff"}><For each={(desk.view()?.capturedChanges ?? []).filter(file => unit().messageIDs.includes(file.placementMessageID) && changes().some(row => row.placementMessageID === file.placementMessageID && row.files.some(part => part.path === file.path)))}>{file =>
        <EventCard title={file.path} status={`+${file.additions} −${file.deletions}`} tone="tool" onClick={() => props.go("diff", { ...subject(), file: file.path, messageID: file.placementMessageID, revision: computePatchHash(file) })}/>
      }</For></Match>
      <Match when={item().kind === "shell"}><For each={unit().shells}>{shell => {
        const record = createMemo(() => evidenceAt(props.reader.evidence.events(), shell.eventID, shell.messageID))
        const inspect = () => {
          const row = record()
          if (!row || row.shortened) return props.openSession(subject().sessionID, shell.messageID)
          props.reader.evidence.inspect(row, item().id)
        }
        return <EventCard title={commandPreview(shell.command) ?? "Shell"} tone={shell.exit ? "danger" : "tool"}
          status={shell.exit === undefined ? label(shell.status) : `Exit ${shell.exit}`}
          attempt={record() && !record()?.shortened ? shell : undefined} onClick={inspect}/>
      }}</For></Match>
      <Match when={item().kind === "gate"}><PendingRows phone={props} items={decisions().filter(row => `gate:${row.key}` === item().id)} sessionID={subject().sessionID}/></Match>
    </Switch>
  }
  return <>
    <Earlier desk={desk}/>
    <Show when={units().length}><Search label="Search board" value={filter()} onChange={search}/></Show>
    <div class="phone-events" role="list" aria-label="Work by prompt">
      <For each={[...groups().keys()]} fallback={<><PhoneNotice>{term() ? "No work matches that search." : "No work recorded in this conversation yet."}</PhoneNotice><Show when={!units().length}><PendingRows phone={props} items={decisions()} sessionID={subject().sessionID}/></Show></>}>{id => {
        const items = createMemo(() => new Map(groups().get(id)?.lanes.flatMap(lane => lane.sheets.map(sheet => [sheet.id, sheet] as const))))
        return <div data-unit={id} role="listitem" class="phone-board">
          <For each={[...items().keys()]}>{key => <div data-sheet-id={key} data-lane={items().get(key)?.lane}>{render(() => items().get(key)!, id)}</div>}</For>
        </div>
      }}</For>
    </div>
    <PhoneRow title="Timeline" icon="history" onClick={() => props.go("timeline", subject())}/>
    <PhoneRow title="Focus" icon="chat" onClick={() => props.openSession(subject().sessionID)}/>
  </>
}

function Find(props: PanelProps) {
  const desk = props.desk
  const [query, setQuery] = desk.nav.value("find")
  const [last, setLast] = desk.nav.value("lastMatch")
  const [result, setResult] = createSignal<HistoryFind | "searching">()
  const busy = () => result() === "searching"
  const text = () => query().trim()
  const rows = createMemo(() => text() ? visibleTranscriptMessages(desk.view()?.messages ?? []).filter(message => visibleMessageText(message).toLowerCase().includes(text().toLowerCase())).toReversed() : [])
  let revision = 0
  const cancel = () => {
    revision++
    if (busy()) desk.store.cancelHistoryJump()
    setResult(undefined)
  }
  onCleanup(cancel)
  const run = async () => {
    if (!text() || busy() || !desk.verified()) return
    const ticket = ++revision
    const current = desk.ticket()
    setResult("searching")
    const found = await desk.store.findInHistory(text(), last() || undefined)
    if (ticket !== revision) return
    if (!current()) return cancel()
    setResult(found)
    if (found?.status !== "found") return
    setLast(found.id)
    props.openSession(desk.owner()!, found.id)
  }
  return <>
    <form role="search" onSubmit={event => { event.preventDefault(); void run() }}>
      <Search label="Find in conversation" limit={256} value={query()} onChange={value => { cancel(); setQuery(value); setLast("") }}/>
      <PhoneButton type="submit" disabled={!text() || !desk.verified()} busy={busy()}>{last() ? "Older match" : "Find"}</PhoneButton>
    </form>
    <Show when={result()}><PhoneNotice>{findNotice(result(), !!last())}</PhoneNotice></Show>
    <Show when={text()}><PhoneSection title="Loaded messages"/>
      <PageList items={rows()} fallback={<PhoneNotice>No match in the loaded messages.</PhoneNotice>}>{message => <PhoneRow title={visibleMessageText(message).slice(0, 240)} icon="chat" detail={"created" in message ? dateLabel(message.created) : undefined} onClick={() => props.openSession(desk.owner()!, message.id)}/>}</PageList>
    </Show>
  </>
}

function tables(message?: RemoteMessageView) {
  if (message?.kind !== "assistant" || message.shortened) return []
  return message.parts.flatMap(part => {
    if (part.kind !== "text") return []
    const markdown = marked.lexer(part.text).filter((token): token is Tokens.Table => token.type === "table")
      .map(token => [token.header.map(cell => cell.text), ...token.rows.map(row => row.map(cell => cell.text))])
    const data = composition(part.text).components.flatMap(entry => entry.rows.length ? [[entry.columns, ...entry.rows]] : [])
    const quote = (text: string) => /[\t\r\n"]/u.test(text) ? `"${text.replaceAll('"', '""')}"` : text
    return [...markdown, ...data].map(table => table.map(row => row.map(quote).join("\t")).join("\n"))
  })
}

function MessageActions(props: PanelProps) {
  const detail = useDetail(props)
  const desk = props.desk
  const page = desk.nav.page()
  onCleanup(() => {
    if (!props.sheet) return
    queueMicrotask(() => {
      if (!desk.nav.sheet() && page === desk.nav.page() && document.activeElement === document.body)
        document.querySelector<HTMLElement>(".phone .phone__scroll")?.focus({ preventScroll: true })
    })
  })
  const messages = createMemo(() => visibleTranscriptMessages(desk.view()?.messages ?? []).filter(row => row.kind === "user" || row.kind === "assistant" || row.kind === "shell"))
  const chosen = createMemo(() => {
    const target = props.target
    if (target.sessionID !== desk.owner() || target.revision && desk.view()?.sourceEpoch !== target.revision) return undefined
    return messages().find(row => row.id === target.messageID)
  })
  const origin = () => ({ sessionID: desk.owner(), messageID: chosen()?.id })
  const text = createMemo(() => {
    const row = chosen()
    if (!row) return undefined
    return visibleMessageText(row) || (row.kind === "assistant" ? row.error?.trim() : undefined)
  })
  const copies = createMemo(() => tables(chosen()))
  const shortened = () => { const row = chosen(); return row?.kind === "assistant" && !!row.shortened }
  const undo = createMemo(() => {
    const view = desk.view()
    const message = chosen()
    return view && message ? undoPromptID(view, message.id, desk.state().history?.gap?.after) : undefined
  })
  const permitted = () => {
    const message = chosen()
    const session = desk.session()
    if (!session || !message || !desk.verified() || !validSessionForkMessageID(message.id) || message.kind === "user" && message.state === "pending") return false
    return !remoteSessionActionEligibilityReason("fork", { scope: session.scope, parentID: session.parentID, running: desk.view()?.status === "running" })
  }
  const copy = async (text: string) => {
    const scope = desk.ticket()
    await detail.copy(text)
    if (scope() && props.sheet) props.back()
  }
  const events = createMemo(() => props.reader.evidence.events().filter(item => item.node.messageID === chosen()?.id && !item.shortened && (item.tool || item.shell || item.answer)))
  const pending = () => { const row = chosen(); return row?.kind === "user" && row.state === "pending" }
  return <Show when={chosen()} fallback={<>
    <PhoneNotice>{props.target.messageID ? "This message is no longer in the loaded history." : "Choose a message."}</PhoneNotice>
    <PageList items={messages().toReversed()} fallback={<PhoneNotice>No messages in this chat yet.</PhoneNotice>}>{row => <PhoneRow title={visibleMessageText(row).slice(0, 150) || row.id} icon="chat" popup onClick={() => props.showSheet("message", { sessionID: desk.owner(), messageID: row.id, revision: desk.view()?.sourceEpoch })}/>}</PageList>
    <Earlier desk={desk}/>
  </>}>{row => <MessageChoices phone={props} messageID={row().id}>
    <p class="phone-excerpt">{text()?.slice(0, 240) || row().id}</p>
    <Show when={shortened()}><PhoneNotice>Shortened reply. Read the original in Focus.</PhoneNotice></Show>
    <Show when={text()}>{content => <PhoneRow title={shortened() ? "Copy excerpt" : row().kind === "assistant" ? "Copy answer" : "Copy message"} value="Text" icon="copy" onClick={() => void copy(content())}/>}</Show>
    <For each={copies()}>{(table, index) => <PhoneRow title={copies().length === 1 ? "Copy table" : `Copy table ${index() + 1}`} value="TSV" icon="copy" onClick={() => void copy(table)}/>}</For>
    <Show when={pending()} fallback={<>
      <PhoneRow title="Fork here" value="New session" icon="git-fork" disabled={!permitted()} onClick={() => props.go("newfork", origin())}/>
      <PhoneRow title="Revert to here" value="Review" icon="undo" disabled={!undo()} onClick={() => {
        const messageID = undo()
        if (messageID) props.go("undo", { sessionID: desk.owner(), messageID, revision: desk.view()?.sourceEpoch })
      }}/>
      <PhoneRow title="Jump to turn" value="Timeline" icon="history" onClick={() => props.go("timeline", origin())}/>
    </>}><PhoneRow title="Pending prompts" value="Review" icon="queue" onClick={() => props.go("pending", origin())}/></Show>
    <For each={events()}>{entry => <PhoneRow title={entry.answer ? "Inspect reply" : "Tool details"} detail={entry.node.label} icon="code" onClick={() => props.go(entry.answer ? "answer" : "tool", { ...origin(), itemID: entry.node.id, callID: entry.tool?.callID, revision: entry.epoch })}/>}</For>
    <PhoneRow title="Export" value="Save" icon="download" disabled={!desk.verified()} onClick={() => {
      const message = chosen()
      if (message && desk.verified()) props.go("export", { ...origin(), revision: desk.view()?.sourceEpoch, shellID: message.kind === "shell" ? message.shellID : undefined })
    }}/>
  </MessageChoices>}</Show>
}

function Terminal(props: PanelProps) {
  const detail = useDetail(props)
  const sessions = () => selectedTeam(detail)
  const sessionID = detail.view()!.id
  const executions = createMemo(() => sessions()?.shells.filter(job => job.ownerID === sessionID) ?? [])
  const events = createMemo(() => props.reader.evidence.events().filter(item => item.terminal && !item.shortened && item.session === sessionID).toReversed())
  return <>
    <PhoneNotice>{props.desk.props.machine} · Start new shell commands in the terminal on that machine. Remote can inspect their output.</PhoneNotice>
    <PageList items={executions()}>{job => <PhoneRow title={job.command} value={job.status} detail={job.cwd} icon="terminal" onClick={() => props.go("shell", { sessionID, shellID: job.id, itemID: job.ownerID, revision: shellExecution(job) })}/>}</PageList>
    <PhoneSection title="Recorded commands"/>
    <PageList items={events()} fallback={<PhoneNotice>No commands in the loaded conversation.</PhoneNotice>}>{entry => <PhoneRow title={entry.command ?? entry.preview ?? entry.node.label} detail={dateLabel(entry.started)} icon="code" value={entry.exit === undefined ? entry.status : `Exit ${entry.exit}`} onClick={() => props.go("tool", {
      sessionID, itemID: entry.node.id, messageID: entry.node.messageID, callID: entry.tool?.callID, revision: entry.epoch,
    })}/>}</PageList>
    <Earlier desk={props.desk}/>
    <PhoneRow title="All shells" icon="terminal" onClick={() => props.go("shells", { sessionID })}/>
  </>
}

export function ChildPreview(props: PanelProps) {
  const detail = useDetail(props)
  const task = createMemo(() => selectedTeam(detail)?.tasks.find(row => row.sessionID === props.target.taskID &&
    (!props.target.revision || props.target.revision === taskExecution(row)) && props.desk.visible(row.sessionID)))
  const remote = detail.remote
  const snapshot = createRemoteQuery(remote.store.queryClient, () => remote.queries.childSnapshot(remote.scope(), detail.current() && !!task(), task()?.sessionID ?? "", task()?.revision ?? 0))
  const content = createMemo(() => visibleTranscriptMessages(snapshot().data?.messages ?? []).flatMap(message => {
    const text = visibleMessageText(message)
    return text ? [{ kind: message.kind, text }] : []
  }))
  return <Show when={task()}>{worker => <section class="phone-child" aria-label="Child conversation" aria-busy={snapshot().isFetching}>
    <PhoneSection title="Latest conversation"/>
    <Show when={snapshot().isError}><PhoneNotice error>{snapshot().error?.message}</PhoneNotice></Show>
    <Show when={!detail.current()}><PhoneNotice>Reconnect to refresh this conversation.</PhoneNotice></Show>
    <Show when={snapshot().isPending && detail.current()}><PhoneNotice>Loading child conversation…</PhoneNotice></Show>
    <For each={content()} fallback={snapshot().isSuccess && <PhoneNotice>No messages to preview.</PhoneNotice>}>{item =>
      <article class="pd-fact"><strong>{label(item.kind)}</strong>{item.text}</article>
    }</For>
    <Show when={snapshot().data?.before}><PhoneRow title="Open full child history" icon="history" onClick={() => props.openSession(worker().sessionID)}/></Show>
    <PhoneRow title="Refresh conversation" icon="refresh" disabled={!detail.current() || snapshot().isFetching} onClick={() => void snapshot().refetch({ cancelRefetch: false })}/>
  </section>}</Show>
}

export function RunDetails(props: PanelProps) {
  if (props.sheet === "trace") return <Trace {...props}/>
  const desk = props.desk
  const detail = useDetail(props)
  const session = () => desk.view()?.id
  const team = createMemo(() => session() ? selectedTeam(detail) : undefined)
  const activity = createMemo(() => footerStatus(undefined, team()).tail.map(item => item.text).join(" · "))
  const inventory = (kind: "subagents" | "shell") => teamInventoryCount(team(), kind)?.toString()
  const target = () => ({ sessionID: session() })
  const policy = () => desk.view()?.autonomy
  const goal = useGoalStatus(desk.view)
  const controls = useAutonomyControls(desk.view)
  const readOnly = () => !detail.current() || !!desk.session()?.parentID || !policy() || policy()?.effectivePending
  const cycleApproval = () => {
    if (readOnly() || controls.approvalPending()) return
    const mode = nextApprovalMode(controls.modes())
    void desk.store.setAutonomous({ permissions: mode, guardrails: mode, answers: mode })
  }
  const cycleExecution = () => {
    if (readOnly() || controls.executionPending()) return
    void desk.store.setExecution(nextExecutionMode(controls.execution()))
  }
  const decisions = createMemo(() => phoneDecisions(desk.view(), team()))
  const project = createMemo(() => session() === props.projects.currentSessionID() && session() ? props.projects.membership() : undefined)
  const stale = () => props.projects.freshness().stale || !props.projects.connected()
  const deferred = () => policy()?.effective?.deferred ?? policy()?.defer !== undefined
  const keep = createRemoteQuery(desk.store.queryClient, () => desk.remote.queries.keepAwake(desk.remote.scope(), desk.online() && !!session()))
  const awake = createMemo(() => keepAwakeView({ keepAwake: keepAwakeState(keep()), reachable: desk.online() }))
  const risk = () => {
    const current = keepAwakeState(keep())
    if (!deferred()) return undefined
    if (!desk.online() || current.read !== "ready" || !current.status) return "Deferred · sleep protection unconfirmed"
    return current.status.state === "on" ? "Deferred" : "Deferred · machine may sleep"
  }
  const canEdit = () => desk.nav.page().fresh || !!desk.session() && !desk.session()?.archived && !isManagedSubagent(desk.session())
  const model = () => desk.binding()?.selected() ?? desk.view()?.model ?? desk.session()?.model
  const agent = () => desk.context().agent ?? desk.view()?.agent ?? desk.session()?.agent
  const context = createMemo(() => {
    const window = contextWindowDisplay(desk.view(), model())
    const speed = generationSpeedDisplay(desk.view(), model())
    return [window && `${window.usedPercent}% used · ${window.leftPercent}% left`, speed?.label].filter(Boolean).join(" · ") || undefined
  })
  const pendingModel = createMemo(() => {
    const binding = desk.binding()
    const selected = desk.session()
    if (!binding || !selected || !desk.memory.models[0]()[binding.key]) return false
    const choice = modelSelection(desk.catalog()?.models ?? [], binding.selected())
    return !choice.blocked && (!!desk.memory.forced[0]()[binding.key] || !sameModel(choice.model, nextMessageModel(selected, desk.catalog())))
  })
  const modelText = createMemo(() => {
    const current = model()
    if (!current) return "Auto"
    const options = desk.catalog()?.models ?? []
    const option = options.find(item => item.id === current.id && item.providerID === current.providerID)
    const name = option ? modelDisplayName(options, option) : current.id
    if (current.providerID === "grok") return [option ? name : modelDisplayLabel({ providerID: current.providerID, id: current.id }), current.variant, current.profile].filter(Boolean).join(" · ")
    return [`${option?.providerName ?? current.providerID}/${name}`, current.profile, current.variant && effortLabel(current.variant)].filter(Boolean).join(" · ")
  })
  return <>
    <Show when={session()}>{id => <>
      <Show when={decisions().length}><PhoneRow title="Reviews" value={String(decisions().length)} tone="warning" icon="shield" onClick={() => props.go("reviews", target())}/></Show>
      <PendingRows phone={props} items={decisions()} sessionID={id()}/>
      <ForegroundStop phone={props} detail={detail}/>
      <Show when={props.reader.evidence.followed()}><PhoneRow title="Return to evidence" icon="bookmark" popup onClick={() => {
        props.back()
        props.reader.evidence.revisit()
      }}/></Show>
      <PhoneRow title="Board" icon="layers" onClick={() => props.go("board", target())}/>
      <PhoneRow title="Timeline" icon="history" onClick={() => props.go("timeline", target())}/>
      <PhoneRow title="Team & processes" icon="team" detail={activity()} description={activityDescription(team())} onClick={() => props.go("team", target())}/>
      <PhoneRow title="Captured changes" icon="diff" onClick={() => props.go("changes", target())}/>
      <PhoneRow title="Context" icon="usage" detail={context()} onClick={() => props.go("context", target())}/>
      <Show when={project()}>{current => <div class="phone-project-context" data-stale={stale()}>
        <PhoneRow title="Project" icon="layers" detail={`${label(current().role)} of ${current().detail.name}`} value={stale() ? props.projects.freshness().text : undefined} valueTone="warning"
          onClick={() => props.go("project", { ...target(), projectID: current().detail.id, revision: String(current().detail.revision) })}/>
      </div>}</Show>
      <Show when={!desk.session()?.parentID && policy()}>
        <PhoneRow title="Goal" icon="target" value={goal.goalActive() ? "Active" : "Off"} valueTone={goal.goalActive() ? "warning" : "muted"}
          detail={goal.goalActive() ? `Iteration ${goal.goal()?.iteration}` : undefined} label={goal.requestLabel()}
          description={goal.requestLabel() ? goal.requestText() : goal.goalActive() ? `Goal active · ${goal.goal()?.text}` : "Goal off"}
          busy={goal.busy()} progress={goal.requestLabel() ? <GoalProgress label={goal.requestLabel()} busy={goal.busy()}/> : undefined}
          onClick={() => props.go("goal", target())}/>
      </Show>
      <PhoneRow title="Approvals" icon="shield" value={controls.approval()} onClick={() => props.go("autonomy", target())}/>
      <Show when={!desk.session()?.parentID}>
        <PhoneRow title={controls.approvalPending() ? "Updating approval…" : controls.switchTo()} icon="shield" label={controls.details()}
          description={controls.approvalPending() ? "Updating approval…" : controls.switchTo()} tooltip={`${controls.details()} · ${controls.switchTo()}`}
          busy={controls.approvalPending()} disabled={readOnly()} onClick={cycleApproval}/>
        <Show when={policy()}>
          <PhoneRow title="Execution" value={controls.executionLabel()} valueTone={controls.execution() === "full_access" ? "warning" : "success"}
            label={`Execution: ${controls.executionLabel()}`} description={controls.executionPending() ? "Updating execution…" : controls.executionSwitchTo()}
            tooltip={`Execution: ${controls.executionLabel()} · ${controls.executionSwitchTo()}`} busy={controls.executionPending()} disabled={readOnly()} onClick={cycleExecution}/>
        </Show>
      </Show>
      <PhoneRow title="Keep awake" icon="laptop" value={awake().label} detail={risk()} valueTone={awake().alert || deferred() && awake().label !== "On" ? "warning" : "muted"} onClick={() => props.go("status", target())}/>
    </>}</Show>
    <Show when={canEdit()}>
      <div class="phone-draft-options">
        <PhoneRow title="Agents" icon="user" detail={agent() ?? "Default agent"} popup onClick={() => props.showSheet("agents", target())}/>
        <PhoneRow title="Models" icon="cpu" detail={modelText()} popup onClick={() => props.showSheet("models", target())}
          description={pendingModel() ? `${modelText()} · applies with your next send` : undefined}/>
      </div>
    </Show>
    <PhoneRow title="Notifications" icon="bell" popup value={props.inbox.view().label} onClick={() => props.showSheet("setnotifications", { screen: 70 })}/>
    <PhoneRow title="Find screens" icon="search" popup onClick={() => props.showSheet("search")}/>
    <Show when={session()}>
      <PhoneRow title="Find in conversation" icon="search" onClick={() => props.go("find", target())}/>
      <PhoneRow title="More tools" icon="more" onClick={() => props.go("more", target())}/>
    </Show>
    <Show when={canEdit()}><PhoneRow title={desk.nav.editorHidden() ? "Show composer" : "Hide composer"} icon="chat" onClick={() => { desk.nav.setEditorHidden(value => !value); props.back() }}/></Show>
    <Show when={!session() && !desk.nav.page().fresh}><NeedChat phone={props}/></Show>
    <Show when={session()}>
      <PhoneRow title="Subagents" icon="team" value={inventory("subagents")} onClick={() => props.go("subagents", target())}/>
      <PhoneRow title="Shells" icon="terminal" value={inventory("shell")} onClick={() => props.go("shells", target())}/>
    </Show>
    <For each={team()?.tasks.filter(row => desk.visible(row.sessionID))}>{task => <section class="phone-worker" data-task-id={task.sessionID}>
      <PhoneRow title={task.agent ?? "Worker"} icon="team" detail={task.description} value={label(taskStateLabel(task))}
        onClick={() => props.go("agent", { ...target(), taskID: task.sessionID, revision: taskExecution(task) })}/>
      <dl><For each={usageSlots(task, { loading: team()?.economicsLoading, accountingUnsupported: team()?.accountingUnsupported })}>{slot =>
        <div><dt>{slot.label}</dt><dd>{slot.value}</dd></div>
      }</For></dl>
    </section>}</For>
    <Show when={team()}>{family => <ShellRows phone={props} team={family} sessionID={session()!} rows={family().shells.filter(row => desk.visible(row.ownerID))}/>}</Show>
  </>
}

export function Conversation(props: PanelProps) {
  const desk = props.desk
  const cause = () => desk.state().live?.cause
  const stale = () => props.target.sessionID && props.target.sessionID !== desk.owner()
  return <>
    <Show when={props.id !== "focus" && !desk.nav.page().fresh && desk.view() && !desk.verified()}><PhoneNotice error={!!cause()}>{cause() ? liveCauseText(cause()!) : "Reconnecting to this conversation…"}</PhoneNotice></Show>
    <Switch fallback={<NeedChat phone={props}/> }>
      <Match when={props.id === "focus"}><Focus {...props}/></Match>
      <Match when={!stale() && desk.view()?.id} keyed>{_sessionID => <Switch>
        <Match when={props.id === "timeline"}><Timeline {...props}/></Match>
        <Match when={props.id === "board"}><Board {...props}/></Match>
        <Match when={props.id === "message"}><MessageActions {...props}/></Match>
        <Match when={props.id === "terminal"}><Terminal {...props}/></Match>
        <Match when={props.id === "find"}><Find {...props}/></Match>
      </Switch>}</Match>
    </Switch>
  </>
}
