import { Index, Show, createEffect, createMemo, createSignal, on, type JSX } from "solid-js"
import { CustomSelect } from "../../ui/custom-select"
import { Icon } from "../../ui/icon"
import { catalogKey } from "../catalog"
import { useRemote } from "../context"
import type { RemoteMessageView } from "../projection"
import { emptyRecall, recallDetails, recallNothingShown, recallNotice, type RecallEntry } from "../presentation/cue-recall"
import { FocusScenery } from "./workspace-overview"
import { pendingTrayItems, selectedTranscript, userMessageDisplay } from "../view-model"
import { KeyedRows } from "./keyed-rows"
import type { PaletteModelBinding } from "./command-palette-model"
import { autoModelLabel, effortLabel, filterModelOptions, modelSelection, modelSpeeds, orderedModelOptions, orderedVariants, pickModelOption, profileForModel, switchModelSpeed, variantsForModel, type ModelPickerOption } from "./composer-logic"
import { CustomModelForm, modelProfiles, modelWithProfile } from "./model-control"
import { browserTargetSummary } from "./management-pages-model"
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

export function ProfileEffortPage(props: { readonly sessionID?: string; readonly binding?: PaletteModelBinding }): JSX.Element {
  const remote = useRemote()
  const [query, setQuery] = createSignal("")
  const [custom, setCustom] = createSignal(false)
  let customTrigger: HTMLButtonElement | undefined
  const catalog = createMemo(() => props.sessionID ? remote.state().catalogs[catalogKey({ sessionID: props.sessionID })] : undefined)
  const ready = () => remote.state().transport.kind === "open" && remote.state().connection.kind === "connected"
  const models = () => catalog()?.models ?? []
  const selected = () => props.binding?.selected()
  const selection = createMemo(() => modelSelection(models(), selected()))
  const option = createMemo(() => models().find(item => item.providerID === selected()?.providerID && item.id === selected()?.id))
  const profiles = createMemo(() => modelProfiles(option()))
  const efforts = createMemo(() => orderedVariants(variantsForModel(option(), selected()?.profile)))
  const speeds = createMemo(() => modelSpeeds(models(), selected()))
  const auto = () => props.binding?.auto?.()
  const ordered = createMemo(() => orderedModelOptions(models(), props.binding?.recent() ?? [], selected()))
  const matches = createMemo(() => filterModelOptions(ordered(), selected(), query()))
  const profile = (item: ModelPickerOption) => profileForModel(models(), selected(), item)
  const identity = (item: ModelPickerOption) => JSON.stringify([item.providerID, item.id, profile(item), item.recentSelection?.id, item.recentSelection?.variant])
  const choose = (item: ModelPickerOption) => {
    const binding = props.binding
    if (!binding) return
    const next = pickModelOption(models(), item, binding.selected(), binding.rememberedVariant)
    if (next) binding.choose(next)
  }
  const chooseProfile = (name: string) => {
    const item = option()
    if (!item || !profiles().some(row => row.value === name)) return
    props.binding?.choose(modelWithProfile(item, name, selected()?.variant, props.binding.rememberedVariant(item, name || undefined)))
  }
  const chooseEffort = (variant: string) => {
    const current = selected()
    if (!current || variant && !efforts().includes(variant)) return
    props.binding?.choose({ providerID: current.providerID, id: current.id, ...(current.profile ? { profile: current.profile } : {}), ...(variant ? { variant } : {}) })
  }
  const chooseSpeed = (value: string) => {
    const speed = speeds()?.options.find(item => item.speed === value && item.available)
    const next = speed && switchModelSpeed(models(), selected(), speed.speed)
    if (next) props.binding?.choose(next)
  }
  const identityKey = createMemo(() => props.binding?.key)
  createEffect(on(identityKey, () => { setQuery(""); setCustom(false) }))
  return <section class="session-tool-page session-tool-page--models" data-suite-surface="profile-effort">
    <Show when={props.binding && catalog()?.status === "ready"} fallback={<div role="status" class="session-tool-page__empty">
      {!props.sessionID ? "Open a Session to change its model." : catalog()?.status === "loading" ? "Loading models…" : catalog()?.message ?? "Models are unavailable for this Session."}
      <Show when={props.sessionID && catalog()?.status === "error"}><button type="button" class="button button--secondary" disabled={!ready()} onClick={() => { if (props.sessionID) void remote.store.loadCatalog({ sessionID: props.sessionID }, { refresh: true }) }}>Refresh catalog</button></Show>
    </div>}>
      <div class="access-row"><Icon name="settings" size={18} /><strong class="access-row__copy">Profile</strong>
        <CustomSelect label="Profile" placeholder={option() ? "Choose a profile" : "Choose a model"} value={selected()?.profile ?? ""} options={option() ? profiles() : []} disabled={!ready() || !option() || !option()?.profiles?.length && !selected()?.profile} onChange={chooseProfile} />
      </div>
      <div class="access-row"><Icon name="settings" size={18} /><strong class="access-row__copy">Reasoning</strong>
        <CustomSelect label="Reasoning" placeholder={efforts().length ? "Choose effort" : "Not offered"} value={selected()?.variant ?? ""}
          options={[...(efforts().length && (option()?.enabled !== false || option()?.profiles?.length) ? [{ value: "", label: "Default" }] : []), ...efforts().map(value => ({ value, label: effortLabel(value) }))]}
          disabled={!ready() || !efforts().length} onChange={chooseEffort} />
      </div>
      <div class="access-row"><Icon name="settings" size={18} /><strong class="access-row__copy">Speed</strong>
        <CustomSelect label="Speed" placeholder="Not offered" value={speeds()?.active} options={speeds()?.options.filter(item => item.available).map(item => ({ value: item.speed, label: item.label })) ?? []}
          disabled={!ready() || (speeds()?.options.filter(item => item.available).length ?? 0) < 2} onChange={chooseSpeed} />
      </div>
      <Show when={selection().warning}>{warning => <p class="field__hint" role="status">{warning()}</p>}</Show>
      <label class="session-tool-page__search"><Icon name="search" size={17} /><input type="search" aria-label="Search models" placeholder="Search models" value={query()} onInput={event => setQuery(event.currentTarget.value)} /></label>
      <ul class="session-tool-page__rows" aria-label="Models">
        <Show when={"auto".includes(query().trim().toLowerCase()) && auto()}>{control => <li><button class="access-row" type="button" aria-label="Auto" aria-pressed={control().active} onClick={() => { if (!control().active) control().choose() }}>
          <Icon name="cpu" size={18} /><span class="access-row__copy"><strong>Auto</strong><small>{control().using ? autoModelLabel(models(), control().using) : "Agent's or default model"}</small></span>
          <Show when={control().active}><Icon name="check" size={16} /></Show><Icon name="chevron-right" size={16} />
        </button></li>}</Show>
        <KeyedRows rows={matches()} identity={identity}>{row => {
          const current = () => !auto()?.active && (speeds()?.base ?? option())?.id === row().id && row().providerID === selected()?.providerID && profile(row()) === selected()?.profile
          const detail = () => [row().providerName ?? row().providerID, row().speed?.base ?? row().id, profile(row())].filter(Boolean).join(" · ")
          return <li><button type="button" class="access-row" aria-label={`${row().name} · ${detail()}`} aria-pressed={current()} disabled={!ready()} onClick={() => choose(row())}>
            <Icon name="cpu" size={18} /><span class="access-row__copy"><strong>{row().name}</strong><small>{detail()}</small></span>
            <Show when={current()}><Icon name="check" size={16} /></Show><Icon name="chevron-right" size={16} />
          </button></li>
        }}</KeyedRows>
      </ul>
      <Show when={!matches().length && !("auto".includes(query().trim().toLowerCase()) && auto())}><p role="status">No matching models.</p></Show>
      <Show when={props.binding?.custom}>{submit => <>
        <button ref={customTrigger} type="button" class="button button--secondary model-control__custom" aria-expanded={custom()} disabled={!ready()} onClick={() => setCustom(value => !value)}><Icon name="plus" size={16} />Custom model</button>
        <Show when={custom()}><CustomModelForm submit={submit()} models={models()} accepted={() => { setCustom(false); customTrigger?.focus() }} /></Show>
      </>}</Show>
    </Show>
  </section>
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

export function ToolDetailsPage(props: {
  readonly selected: boolean
  readonly available: boolean
  readonly onLibrary: () => void
  readonly onInspect: () => void
}): JSX.Element {
  const remote = useRemote()
  const notice = () => {
    if (!props.selected) return "Choose a Session to inspect its tool calls."
    if (props.available) return "A tool call is ready to inspect in this conversation."
    const history = selectedTranscript(remote.state())
    if (history.state === "loading") return "Loading conversation…"
    if (history.state === "disconnected" || history.state === "recovering") return "Reconnect to the machine to check for tool calls."
    if (history.state === "unavailable" || history.state === "stale") return history.detail
    return sessionToolPrerequisite(79)
  }
  return <section class="session-tool-page" data-suite-surface="tool-details">
    <p class="session-tool-page__empty" role="status">{notice()}</p>
    <div class="session-tool-page__actions">
      <Show when={props.available}><button type="button" class="button button--primary" onClick={props.onInspect}>Inspect tool call</button></Show>
      <button type="button" class="button button--secondary" onClick={props.onLibrary}>Session library</button>
    </div>
  </section>
}

export function ManualTakeoverPage(props: {
  readonly selected: boolean
  readonly onSetup: () => void
  readonly onLibrary: () => void
}): JSX.Element {
  const remote = useRemote()
  const summary = () => browserTargetSummary(props.selected ? remote.state().interaction : undefined, remote.state().transport.kind)
  return <section class="session-tool-page session-tool-page--takeover" data-suite-surface="manual-takeover">
    <div class="session-tool-page__card">
      <div role="status">
        <strong>{summary().label}</strong>
        <p>{summary().detail}</p>
      </div>
      <Show when={props.selected} fallback={<button type="button" class="button button--secondary" onClick={props.onLibrary}>Session library</button>}>
        <button type="button" class="button button--secondary" onClick={remote.store.refreshInteraction}
          disabled={!remote.state().interaction || summary().state === "checking" || summary().state === "disconnected"}>Refresh interaction status</button>
      </Show>
    </div>
    <button type="button" class="button button--secondary" onClick={props.onSetup}>Mac setup</button>
  </section>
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
  return <div class="session-tool-page session-tool-page--recall">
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
