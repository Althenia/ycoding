import { Index, Show, createEffect, createMemo, createSignal, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import type { RemoteMessageView } from "../projection"
import { emptyRecall, recallDetails, recallNothingShown, recallNotice } from "../presentation/cue-recall"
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
    <div class="session-tool-page__actions">
      <Show when={team()?.sideChatNext}><button type="button" class="button button--secondary" disabled={team()?.sideChatLoading} onClick={() => void remote.store.loadMoreSideChats()}>Load older</button></Show>
      <button type="button" class="button button--secondary" disabled={busy() || !remote.state().view} onClick={() => void create()}>New side chat</button>
    </div>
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

export function recallPageRows(messages: readonly RemoteMessageView[]) {
  const newest: { readonly key: string; readonly title: string; readonly rows: readonly { readonly label: string; readonly value: string }[]; readonly source: boolean }[] = []
  for (let index = messages.length - 1; index >= 0 && newest.length < listedRecalls; index--) {
    const message = messages[index]!
    if (message.kind !== "recall") continue
    const nothing = recallNothingShown(message.entry)
    const details = recallDetails(message.entry)
    if (nothing) newest.unshift({ key: JSON.stringify([message.id]), title: nothing, rows: details.header, source: false })
    else newest.unshift(...details.items.map((item) => ({
      key: JSON.stringify([message.id, item.target.kind, item.target.id, item.target.sourceID, item.target.revision]),
      title: item.title,
      rows: item.rows,
      source: true,
    })))
  }
  return newest.slice(-listedRecalls)
}

export function CueRecallPage(props: { readonly onMemorySettings: () => void; readonly onViewContext: () => void }): JSX.Element {
  const remote = useRemote()
  const total = createMemo(() => (remote.state().view?.messages ?? []).reduce((count, message) => count + (message.kind === "recall" ? message.entry.items.length : 0), 0))
  const items = createMemo(() => recallPageRows(remote.state().view?.messages ?? []))
  const notice = () => recallNotice(remote.state().view?.recall ?? emptyRecall, total() > items().filter((item) => item.source).length)
  return <div class="session-tool-page">
    <Show when={items().length > 0 && notice()}>{(text) => <p class="session-tool-page__empty">{text()}</p>}</Show>
    <Show when={items().length > 0} fallback={<p class="session-tool-page__empty">{sessionToolPrerequisite(80, remote.state().view?.recall)}</p>}>
      <Show when={total() > 0}>
        <div class="access-row">
          <Icon name="layers" size={18} />
          <span class="access-row__copy"><strong>{total() === 1 ? "1 source recalled" : `${total()} sources recalled`}</strong><small>{remote.state().view?.title ?? "Session"} · This project</small></span>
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
