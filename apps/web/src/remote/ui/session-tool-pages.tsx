import { Index, Show, createEffect, createMemo, createSignal, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import type { RemoteMessageView } from "../projection"
import { emptyRecall, recallDetails, recallNothingShown, recallNotice, type RecallEntry } from "../presentation/cue-recall"
import { FocusScenery } from "./workspace-overview"
import { pendingTrayItems, userMessageDisplay } from "../view-model"
import { KeyedRows } from "./keyed-rows"
import { sessionToolPrerequisite } from "./session-tool-nav"
import "./access-pages.css"
import "./landing.css"
import "./session-tool-pages.css"

export function promptMapRows(messages: Parameters<typeof pendingTrayItems>[0]) {
  return messages.flatMap((message) => {
    if (message.kind !== "user" || message.state === "pending") return []
    const text = userMessageDisplay(message).text.trim()
    return [{ id: message.id, title: text.split("\n")[0] || "Attachment" }]
  }).map((row, index) => ({ ...row, turn: index + 1 }))
}

export function PromptMapPage(props: {
  readonly onOpenTurn: (sessionID: string, messageID: string) => void
  readonly onTimeline: () => void
}): JSX.Element {
  const remote = useRemote()
  const [note, setNote] = createSignal<string>()
  const [busy, setBusy] = createSignal(false)
  const rows = createMemo(() => promptMapRows(remote.state().view?.messages ?? []))
  const fork = async () => {
    const sessionID = remote.state().activeSessionID
    if (!sessionID || busy()) return
    setBusy(true)
    const result = await remote.store.forkSession(sessionID)
    setBusy(false)
    setNote(result.message)
  }
  return <div class="session-tool-page">
    <Show when={rows().length > 0} fallback={<p class="session-tool-page__empty">{sessionToolPrerequisite(78)}</p>}>
      <ul class="session-tool-page__rows" aria-label="Prompts">
        <KeyedRows rows={rows()} identity={(row) => row.id}>{(row) => <li><button type="button" class="access-row" onClick={() => { const sessionID = remote.state().activeSessionID; if (sessionID) props.onOpenTurn(sessionID, row().id) }}>
          <Icon name="map" size={18} />
          <span class="access-row__copy"><strong>{row().title}</strong><small>Turn {row().turn}</small></span>
          <Icon name="chevron-right" size={16} />
        </button></li>}</KeyedRows>
      </ul>
    </Show>
    <div class="session-tool-page__actions">
      <button type="button" class="button button--secondary" disabled={!remote.state().activeSessionID || busy()} onClick={() => void fork()}>Fork conversation</button>
      <button type="button" class="button button--secondary" onClick={props.onTimeline}>Timeline</button>
    </div>
    <Show when={note()}>{(value) => <p role="status">{value()}</p>}</Show>
  </div>
}

export function PendingMessagesPage(props: { readonly onComposer: () => void }): JSX.Element {
  const remote = useRemote()
  const [note, setNote] = createSignal<string>()
  const [busy, setBusy] = createSignal(false)
  const items = createMemo(() => pendingTrayItems(
    remote.state().view?.messages ?? [],
    new Set(remote.state().mutations.filter((item) => item.kind === "prompt" || item.kind === "command").map((item) => item.id)),
  ))
  const revision = (id: string) => {
    const message = remote.state().view?.messages.find((item) => item.id === id)
    return message?.kind === "user" ? message.editRevision : undefined
  }
  const run = async (work: () => Promise<string | undefined>) => {
    if (busy()) return
    setBusy(true)
    setNote(await work())
    setBusy(false)
  }
  const draft = () => remote.state().drafts[remote.state().activeSessionID ?? ""] ?? ""
  const addDraft = () => run(async () => {
    const sessionID = remote.state().activeSessionID
    if (!sessionID) return "Select a Session first."
    const text = draft()
    if (!await remote.store.sendPrompt({ text, delivery: "queue" })) return "The draft was not queued."
    remote.store.setDraft(sessionID, "")
    return undefined
  })
  return <div class="session-tool-page">
    <Show when={items().length > 0} fallback={<p class="session-tool-page__empty">{sessionToolPrerequisite(75)}</p>}>
      <KeyedRows rows={items()} identity={(item) => item.id}>{(item) => {
        const position = () => items().findIndex((row) => row.id === item().id) + 1
        return <section class="session-tool-page__card" aria-label={`Pending message ${position()}`}>
        <p>Pending · {position()}</p>
        <label>Message<input type="text" value={item().text} readonly={revision(item().id) === undefined} disabled={busy()} onChange={(event) => {
          const expected = revision(item().id)
          const text = event.currentTarget.value
          if (expected !== undefined && text.trim() && text !== item().text) void run(() => remote.store.editPendingInput(item().id, expected, text))
        }} /></label>
        <div class="session-tool-page__actions">
          <button type="button" class="button button--primary" disabled={busy()} onClick={() => void run(() => remote.store.settlePendingInput("steer", item().id))}>Send now</button>
          <button type="button" class="button button--secondary" disabled={busy()} onClick={() => void run(() => remote.store.settlePendingInput("remove", item().id))}>Withdraw</button>
        </div>
      </section>
      }}</KeyedRows>
    </Show>
    <div class="session-tool-page__actions">
      <button type="button" class="button button--secondary" disabled={busy() || !draft().trim()} onClick={() => void addDraft()}>Add draft</button>
      <button type="button" class="button button--secondary" onClick={props.onComposer}>Open composer</button>
    </div>
    <Show when={note()}>{(value) => <p role="status">{value()}</p>}</Show>
  </div>
}

export function SideChatsPage(props: { readonly onOpenSession: (sessionID: string) => void }): JSX.Element {
  const remote = useRemote()
  const [note, setNote] = createSignal<string>()
  const [busy, setBusy] = createSignal(false)
  const team = () => remote.state().team
  let requestedRoot: string | undefined
  createEffect(() => {
    const current = team()
    if (current?.status !== "ready") { requestedRoot = undefined; return }
    if (requestedRoot === current.rootID) return
    requestedRoot = current.rootID
    void remote.store.loadTeamControls()
  })
  const reply = async (sessionID: string, form: HTMLFormElement) => {
    const field = form.elements.namedItem("reply") as HTMLInputElement
    if (!field.value.trim() || busy()) return
    setBusy(true)
    const refusal = await remote.store.replyInSession(sessionID, field.value)
    setBusy(false)
    setNote(refusal ?? "Reply sent.")
    if (refusal === undefined) field.value = ""
  }
  const create = async () => {
    if (busy()) return
    setBusy(true)
    const result = await remote.store.createSideChat()
    setBusy(false)
    if (result.status === "ok") return props.onOpenSession(result.sessionID)
    setNote(result.message)
  }
  return <div class="session-tool-page">
    <Show when={remote.state().view} fallback={<p class="session-tool-page__empty">{sessionToolPrerequisite(74)}</p>}>
      {(view) => <button type="button" class="access-row" onClick={() => props.onOpenSession(view().id)}>
        <Icon name="git-branch" size={18} />
        <span class="access-row__copy"><strong>{view().title ?? "Session"}</strong><small>Parent conversation</small></span>
        <Icon name="chevron-right" size={16} />
      </button>}
    </Show>
    <KeyedRows rows={team()?.sideChats ?? []} identity={(chat) => chat.id}>{(chat) => <section class="session-tool-page__card" aria-label={chat().title}>
      <p>{chat().title} · Side chat</p>
      <form class="session-tool-page__reply" onSubmit={(event) => { event.preventDefault(); void reply(chat().id, event.currentTarget) }}>
        <label>Message<input name="reply" type="text" placeholder="Reply in this thread" autocomplete="off" /></label>
        <div class="session-tool-page__actions">
          <button type="submit" class="button button--primary" disabled={busy()}><Icon name="arrow-up" size={16} />Send</button>
          <button type="button" class="button button--secondary" onClick={() => props.onOpenSession(chat().id)}>Open thread</button>
        </div>
      </form>
    </section>}</KeyedRows>
    <Show when={team()?.sideChatStatus === "ready" && team()?.sideChats.length === 0}><p class="session-tool-page__empty">No side chats.</p></Show>
    <details class="preferences__more"><summary>More</summary><div class="session-tool-page__actions">
      <Show when={team()?.sideChatNext}><button type="button" class="button button--secondary" disabled={team()?.sideChatLoading} onClick={() => void remote.store.loadMoreSideChats()}>Load older</button></Show>
      <button type="button" class="button button--secondary" disabled={busy() || !remote.state().view} onClick={() => void create()}>New side chat</button>
    </div></details>
    <Show when={note()}>{(value) => <p role="status">{value()}</p>}</Show>
  </div>
}

export function NewChatLocationPage(props: {
  readonly selectedID: string | undefined
  readonly machineName: string | undefined
  readonly canCreate: boolean
  readonly onSelect: (workspaceID: string) => void
  readonly onAddFolder: () => void
  readonly onNewChat: () => void
  readonly onNewProject: () => void
}): JSX.Element {
  const remote = useRemote()
  const workspaces = () => remote.state().sessionGroups
  const current = () => workspaces().find((item) => item.id === props.selectedID)
  return <div class="session-tool-page">
    <div class="focus-scenery">
      <FocusScenery />
      <div class="focus-scenery__copy">
        <span class="access-kicker">Current workspace</span>
        <p class="access-banner__title">{current()?.directory ?? "No workspace selected"}</p>
      </div>
    </div>
    <ul class="session-tool-page__rows" aria-label="Workspaces">
      <KeyedRows rows={workspaces()} identity={(workspace) => workspace.id}>{(workspace) => <li><button type="button" class="access-row" aria-current={workspace().id === props.selectedID ? "true" : undefined} onClick={() => props.onSelect(workspace().id)}>
        <Icon name="folder" size={18} />
        <span class="access-row__copy"><strong>{workspace().directory}</strong><Show when={props.machineName}><small>{props.machineName}</small></Show></span>
        <Show when={workspace().id === props.selectedID}><Icon name="check" size={16} /></Show>
      </button></li>}</KeyedRows>
    </ul>
    <div class="session-tool-page__actions">
      <button type="button" class="button button--secondary" onClick={props.onAddFolder}><Icon name="plus" size={16} />Add folder</button>
      <button type="button" class="button button--primary" disabled={!props.canCreate} onClick={props.onNewChat}><Icon name="message-square" size={16} />New chat</button>
      <button type="button" class="button button--secondary" onClick={props.onNewProject}>New project</button>
    </div>
  </div>
}

const listedRecalls = 200

type RecallEdge = { readonly id: string; readonly row: number }
type RecallPlace = { readonly index: number; readonly row: number }
type RecallListRow = { readonly key: string; readonly title: string; readonly rows: readonly { readonly label: string; readonly value: string }[]; readonly source: boolean }
export type RecallTurn = "newest" | "oldest" | { readonly before: RecallEdge } | { readonly from: RecallEdge }

function recallRows(entry: RecallEntry): readonly RecallListRow[] {
  const nothing = recallNothingShown(entry)
  const details = recallDetails(entry)
  if (nothing) return [{ key: JSON.stringify([entry.id]), title: nothing, rows: details.header, source: false }]
  return details.items.map((item) => ({
    key: JSON.stringify([entry.id, item.target.kind, item.target.id, item.target.sourceID, item.target.revision]),
    title: item.title,
    rows: item.rows,
    source: true,
  }))
}

function recallRowsAfter(recalls: readonly RecallEntry[], start: RecallPlace) {
  const rows: RecallListRow[] = []
  let { index, row } = start
  while (index < recalls.length && rows.length < listedRecalls) {
    const all = recallRows(recalls[index]!)
    const taken = all.slice(row, row + listedRecalls - rows.length)
    rows.push(...taken)
    row += taken.length
    if (row < all.length) continue
    index++
    row = 0
  }
  return { rows, start, end: { index, row } }
}

function recallRowsBefore(recalls: readonly RecallEntry[], end: RecallPlace) {
  const rows: RecallListRow[] = []
  let { index, row } = end
  while (rows.length < listedRecalls && (index > 0 || row > 0)) {
    if (row === 0) {
      index--
      row = recallRows(recalls[index]!).length
      continue
    }
    const taken = recallRows(recalls[index]!).slice(Math.max(0, row - (listedRecalls - rows.length)), row)
    rows.unshift(...taken)
    row -= taken.length
  }
  return { rows, start: { index, row }, end }
}

export function recallPage(recalls: readonly RecallEntry[], turn: RecallTurn = "newest") {
  const edge = typeof turn === "string" ? undefined : "before" in turn ? turn.before : turn.from
  const at = edge === undefined ? -1 : recalls.findIndex((message) => message.id === edge.id)
  const held = edge === undefined || at < 0 ? undefined : { index: at, row: edge.row }
  const forward = turn === "oldest" || (typeof turn !== "string" && "from" in turn && held !== undefined)
  const page = forward
    ? recallRowsAfter(recalls, held ?? { index: 0, row: 0 })
    : recallRowsBefore(recalls, held ?? { index: recalls.length, row: 0 })
  const edgeAt = (place: RecallPlace) => ({ id: recalls[place.index]!.id, row: place.row })
  return {
    rows: page.rows,
    older: page.start.index > 0 || page.start.row > 0 ? { before: edgeAt(page.start) } : undefined,
    newer: page.end.index < recalls.length ? { from: edgeAt(page.end) } : undefined,
  }
}

export function CueRecallPage(props: { readonly onMemorySettings: () => void; readonly onViewContext: () => void }): JSX.Element {
  const remote = useRemote()
  const [turned, setTurned] = createSignal<{ readonly session: string | undefined; readonly turn: RecallTurn }>({ session: undefined, turn: "newest" })
  const recalls = () => remote.state().view?.recall?.entries ?? []
  const total = createMemo(() => recalls().reduce((count, entry) => count + entry.items.length, 0))
  const page = createMemo(() => recallPage(recalls(), turned().session === remote.state().view?.id ? turned().turn : "newest"))
  const items = () => page().rows
  const turnTo = (turn: RecallTurn | undefined) => {
    if (turn !== undefined) setTurned({ session: remote.state().view?.id, turn })
  }
  const notice = () => recallNotice(remote.state().view?.recall ?? emptyRecall)
  return <div class="session-tool-page">
    <Show when={items().length > 0 && notice()}>{(text) => <p class="session-tool-page__empty">{text()}</p>}</Show>
    <Show when={items().length > 0} fallback={<p class="session-tool-page__empty">{sessionToolPrerequisite(80, remote.state().view?.recall)}</p>}>
      <Show when={total() > 0}>
        <div class="access-row">
          <Icon name="layers" size={18} />
          <span class="access-row__copy"><strong>{total() === 1 ? "1 source recalled" : `${total()} sources recalled`}</strong><small>{remote.state().view?.title ?? "Session"} · This project</small></span>
        </div>
      </Show>
      <Show when={page().older || page().newer}>
        <div class="session-tool-page__actions">
          <button type="button" class="button button--secondary" disabled={!page().older} onClick={() => turnTo("oldest")}>Oldest</button>
          <button type="button" class="button button--secondary" disabled={!page().older} onClick={() => turnTo(page().older)}>Older</button>
          <button type="button" class="button button--secondary" disabled={!page().newer} onClick={() => turnTo(page().newer)}>Newer</button>
          <button type="button" class="button button--secondary" disabled={!page().newer} onClick={() => turnTo("newest")}>Newest</button>
        </div>
      </Show>
      <KeyedRows rows={items()} identity={(item) => item.key}>{(item) => <details class="session-tool-page__card">
        <summary>{item().title}</summary>
        <dl><Index each={item().rows}>{(row) => <div><dt>{row().label}</dt><dd>{row().value}</dd></div>}</Index></dl>
      </details>}</KeyedRows>
    </Show>
    <div class="session-tool-page__actions">
      <button type="button" class="button button--secondary" onClick={props.onMemorySettings}>Memory settings</button>
      <button type="button" class="button button--secondary" onClick={props.onViewContext}>View context</button>
    </div>
  </div>
}
