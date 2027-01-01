import { batch, createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, Show, Switch, untrack } from "solid-js"
import { Portal } from "solid-js/web"
import { isManagedArtifactLink } from "../../artifact"
import { messageReader } from "../../history-window"
import { parseUnifiedPatch } from "../../file-change-diff"
import { mediaLabels } from "../../presentation/media-results"
import { dotSteerDisplay, formatPartDuration, toolElapsed, toolSummary, transcriptPartVisible, type AssistantPart, type RemoteMessageView, type SessionView } from "../../projection"
import { latestPromptProcessing, promptReceipt, userMessageDisplay } from "../../view-model"
import { collectSessionArtifacts } from "../artifact-dock-model"
import { AttachmentDownload } from "../attachment-download"
import { agentTitle, attachmentKey, MessageRow, partKey, ReplyMarkdown, SentContext, ShellOutputSection, ShortenedReply, toolStatusLabel, ToolPart, TranscriptActivityRow } from "../conversation"
import { GuardrailDecisionRows } from "../decision-grades"
import { computePatchHash } from "../focus-changes"
import { UserImage } from "../image"
import { LinkifiedText, MarkdownLinkContext } from "../markdown"
import { isProcessPart } from "../prompt-units"
import { taskExecution } from "../team-model"
import { groupAssistantParts, summarizeToolGroup } from "../tool-grouping"
import { transcriptSelectionText } from "../transcript-copy"
import type { ResolvedFileReference } from "../transcript-links"
import { estimateRowHeight, isProgrammaticScrollEcho, nextRestoreSettle, type TranscriptPosition } from "../transcript-nav"
import { followState, shouldHoldScrollExit, type FollowIntent } from "../transcript-rail"
import { noAnswer, sessionWorking, transcriptRows, unansweredID, type TranscriptRow } from "../transcript-rows"
import { workspaceDisplay } from "../workspace-display"
import { createRowVirtualizer, sameKeys } from "../virtual-rows"
import { PhoneIcon, PhoneMark, PhoneNotice, PhoneRow } from "./controls"
import type { PanelProps, PhoneDesk } from "./desk"
import { DiffCode } from "./details/changes"
import { PendingRows } from "./details/decisions"
import { NeedChat, useDetail } from "./details/shared"
import { selectedTeam } from "./details/team"
import { PromptSlot } from "./editor"
import { PromptResult, ReplyFooter } from "./message-actions"

type Assistant = Extract<RemoteMessageView, { kind: "assistant" }>
type User = Extract<RemoteMessageView, { kind: "user" }>
type Tool = Extract<AssistantPart, { kind: "tool" }>
type FileChange = NonNullable<SessionView["capturedChanges"]>[number]
const isTool = (part: AssistantPart): part is Tool => part.kind === "tool" && transcriptPartVisible(part)
const time = (stamp: number) => new Date(stamp).toLocaleTimeString(undefined, { timeStyle: "short" })
const groupsFor = (message: Assistant) => groupAssistantParts(message.parts.filter(part => part.kind !== "reasoning"), workspaceDisplay().toolCalls)

function openFile(desk: PhoneDesk, messageID: string, reference: ResolvedFileReference) {
  const view = desk.view()
  if (!view) return
  const directory = desk.session()?.directory
  const source = { sessionID: view.id, messageID, file: reference.resolvedPath, itemID: "workspace" }
  if (!isManagedArtifactLink(reference, directory)) { desk.nav.go("files", source); return }
  const entries = collectSessionArtifacts({ sessionID: view.id, sessionDirectory: directory, messages: view.messages,
    capturedChanges: view.capturedChanges, tasks: desk.state().team?.tasks })
  const item = [...entries.session, ...entries.childTasks].find(row => row.reference.resolvedPath === reference.resolvedPath)
  if (!item) { desk.nav.go("artifact", source); return }
  desk.nav.go(item.kind === "image" || item.kind === "gif" ? "image" : "artifact", { ...source, itemID: item.key, taskID: item.ownerSessionID, file: item.path })
}

function Prompt(props: PanelProps & { readonly message: User }) {
  const desk = props.desk
  const display = createMemo(() => userMessageDisplay(props.message))
  const receipt = createMemo(() => {
    const view = desk.view()
    const message = props.message
    const mutation = desk.state().mutations.find(row => row.id === message.id && row.sessionID === view?.id && (row.kind === "prompt" || row.kind === "command"))
    return promptReceipt(message.state, message.delivery, mutation, latestPromptProcessing(view?.status, view?.messages ?? [], message.id))
  })
  return <div class="phone-prompt" role="group" aria-label={props.message.dotsDelivery ? "ChatGPT" : "You"}>
    <div class="phone-prompt__bubble">
      <Show when={props.message.dotsDelivery}><strong>ChatGPT<Show when={props.message.dotsDelivery === "steer"}> · <span>Steer</span></Show></strong></Show>
      <For each={display().images.map(attachmentKey)}>{key => {
        const image = () => display().images[Number(key.split(":")[0])]!
        return <UserImage deviceID={desk.device()!} sessionID={desk.owner()!} digest={image().digest} mime={image().mime} name={image().name}/>
      }}</For>
      <For each={display().files}>{file => <AttachmentDownload file={file}/>}</For>
      <Show when={display().text}>{text => <p><LinkifiedText text={text()}/></p>}</Show>
      <SentContext references={display().references}/>
      <small title={receipt().detail}><time>{time(props.message.created)}</time> · <span role="status" aria-label={receipt().label} aria-description={receipt().detail}>{receipt().state === "queued" ? "Queued" : receipt().label}</span></small>
    </div>
    <Show when={receipt().state === "queued"}>
      <PhoneRow title="Review queued prompt" icon="queue" detail={receipt().detail} onClick={() => props.go("pending", { sessionID: desk.owner(), messageID: props.message.id })}/>
    </Show>
    <PromptResult desk={desk} messageID={props.message.id}/>
  </div>
}

function ChangeCard(props: PanelProps & { readonly file: FileChange }) {
  const file = () => props.file
  const preview = createMemo(() => {
    const patch = file().files.find(row => !row.unavailable && row.diff)
    if (!patch?.diff) return []
    return parseUnifiedPatch(patch.diff)?.unified.filter(line => line.kind === "removed" || line.kind === "added").slice(0, 4) ?? []
  })
  return <button type="button" class="phone-change" aria-label={`Open diff for ${file().path}`} data-revision={computePatchHash(file())} onClick={() => props.go("diff", {
    file: file().path, messageID: file().placementMessageID, revision: computePatchHash(file()), sessionID: props.desk.owner(),
  })}>
    <span><PhoneIcon name="code" size={18}/><strong>{file().path}</strong><PhoneIcon name="arrow-up-right" size={16}/></span>
    <For each={preview()} fallback={<span>+{file().additions} −{file().deletions}</span>}>{line => <DiffCode line={line} language={file().path.split(".").at(-1) ?? ""}/>}</For>
  </button>
}

function Steps(props: PanelProps & { readonly messageID: string; readonly tools: readonly Tool[]; readonly shortened: boolean }) {
  const first = () => props.tools[0]!
  const summary = createMemo(() => summarizeToolGroup(props.tools))
  const label = createMemo(() => {
    if (props.tools.length === 1) return `${toolSummary(first())} · ${toolStatusLabel(first())}`
    if (summary().tone !== "success") return summary().status
    const counts = new Map<string, number>()
    for (const tool of props.tools) {
      const name = tool.name.toLowerCase()
      const category = name === "read" ? "read" : ["edit", "write", "patch", "apply_patch"].includes(name) ? "edit" : "step"
      counts.set(category, (counts.get(category) ?? 0) + 1)
    }
    return [...counts].map(([kind, count]) => kind === "read" ? `${count} ${count === 1 ? "file" : "files"} read` : `${count} ${kind}${count === 1 ? "" : "s"}`).join(" · ")
  })
  const media = () => props.tools.length === 1 && mediaLabels(first()).length > 0
  return <Switch fallback={<div class="phone-steps" data-status={summary().tone}>{label()}</div>}>
    <Match when={!props.shortened && media()}>
      <div class="phone-reply__media" data-call-id={first().callID}>
        <ToolPart part={first} messageID={props.messageID} longest={() => toolElapsed(first())}/>
      </div>
    </Match>
    <Match when={!props.shortened}>
    <button class="phone-steps" type="button" aria-label="Activity" aria-description={label()} aria-haspopup="dialog" data-status={summary().tone}
      onClick={() => props.showSheet("trace", { sessionID: props.desk.owner(), messageID: props.messageID, callID: first().callID, revision: props.desk.view()?.sourceEpoch })}>
      <PhoneIcon name={summary().tone === "success" ? "check" : summary().tone === "error" ? "alert" : "run"} size={17}/>
      <span>{label()}</span><PhoneIcon name="chevron-down" size={17}/>
      <For each={props.tools}>{tool => <span data-call-id={tool.callID} aria-hidden="true"/>}</For>
    </button>
    </Match>
  </Switch>
}

type Shell = Extract<RemoteMessageView, { kind: "shell" }>
const completedShell = (row: Shell) => row.status === "exited" && row.exit === 0 && !!row.shellID && row.shellID !== row.id

export function Trace(props: PanelProps) {
  const desk = props.desk
  if (props.target.shellID) {
    const selected = createMemo(() => {
      const target = props.target
      const view = desk.view()
      const row = view?.messages.find(message => message.id === target.messageID)
      if (!view || target.sessionID !== view.id || target.revision && target.revision !== view.sourceEpoch || row?.kind !== "shell" || row.shellID !== target.shellID || !completedShell(row)) return undefined
      return row
    })
    return <Show when={selected()} fallback={<PhoneNotice>Open the original command to review this step.</PhoneNotice>}>{row =>
      <div data-message-id={row().id} data-shell-id={row().shellID}>
        <PhoneRow title={row().command} label={`Inspect command ${row().command}`} detail={row().shellID} icon="terminal" value="Exit 0" onClick={() => props.go("tool", { ...props.target, itemID: `shell:${row().id}` })}/>
      </div>
    }</Show>
  }
  const tools = createMemo(() => {
    const target = props.target
    const view = desk.view()
    if (!view || target.sessionID !== view.id || target.revision && target.revision !== view.sourceEpoch) return []
    const message = view.messages.find(row => row.id === target.messageID)
    if (message?.kind !== "assistant" || message.shortened) return []
    return groupsFor(message).find(group => group.parts.some(part => part.kind === "tool" && part.callID === target.callID))?.parts.filter(isTool) ?? []
  })
  const longest = () => Math.max(0, ...tools().flatMap(tool => toolElapsed(tool) ?? []))
  return <For each={tools().map(partKey)} fallback={<PhoneNotice>Open the original message to review these steps.</PhoneNotice>}>{(key, index) => {
    const item = () => tools()[index()]!
    const worker = () => item().name === "subagent" ? item().structured?.sessionID : undefined
    const task = () => desk.state().team?.tasks.find(row => row.sessionID === worker())
    const duration = () => toolElapsed(item())
    return <div class="phone-trace" data-call-id={item().callID}>
      <Switch fallback={<div class="pd-embed"><ToolPart part={item} messageID={props.target.messageID!} longest={longest}/></div>}>
        <Match when={task()}>{row => <PhoneRow title={row().agent ?? "Worker"} detail={row().description} value={row().state} icon="team" onClick={() => props.go("agent", { sessionID: desk.owner(), taskID: row().sessionID, revision: taskExecution(row()) })}/>}</Match>
        <Match when={!isProcessPart(item()) && !worker()}><PhoneRow title={toolSummary(item())} icon="code" value={toolStatusLabel(item())} detail={duration() === undefined ? item().callID : formatPartDuration(duration()!)}
          onClick={() => props.go("tool", { ...props.target, callID: item().callID, itemID: key })}/></Match>
      </Switch>
    </div>
  }}</For>
}

function Reply(props: PanelProps & { readonly message: Assistant; readonly continued: boolean; readonly unanswered: boolean }) {
  const message = () => props.message
  const groups = createMemo(() => groupsFor(message()))
  const files = createMemo(() => props.continued ? [] : props.desk.view()?.capturedChanges?.filter(item => item.placementMessageID === message().id) ?? [])
  const author = createMemo(() => {
    const id = message().agent
    const label = id && (props.desk.catalog()?.agents.find(option => option.id === id)?.name ?? agentTitle(id))
    return label === "YCoding" ? undefined : label
  })
  return <section class="phone-reply" aria-label="YCoding reply">
    <div class="phone-reply__by"><PhoneMark/><strong>YCoding</strong><Show when={author()}>{name => <span>{name()}</span>}</Show><time>{time(message().created)}</time></div>
    <For each={groups().map(group => group.key)}>{(_, index) => {
      const group = () => groups()[index()]!
      const text = () => { const part = group().parts[0]; return part?.kind === "text" ? part : undefined }
      return <Show when={text()} fallback={<Steps {...props} messageID={message().id} shortened={!!message().shortened} tools={group().parts.filter(isTool)}/>}>{part =>
        <div class="phone-reply__body"><ReplyMarkdown text={part().text} messageID={message().id} ordinal={part().ordinal} shortened={!!message().shortened} streaming={!message().completed && index() === groups().length - 1}/></div>
      }</Show>
    }}</For>
    <For each={files().map(file => file.path)}>{(_, index) => <ChangeCard {...props} file={files()[index()]!}/>}</For>
    <Show when={!props.continued}>
      <Show when={message().shortened}>{reader => <ShortenedReply reader={reader()}/>}</Show>
      <Show when={message().retry}>{retry => <PhoneNotice>{retry().message ?? retry().code} · Retry {retry().attempt}</PhoneNotice>}</Show>
      <Show when={message().error}>{error => <PhoneNotice error>{error()}</PhoneNotice>}</Show>
      <Show when={message().snapshotUnavailable}>{reason => <PhoneNotice error>{reason()}</PhoneNotice>}</Show>
      <Show when={props.unanswered && !message().snapshotUnavailable}><PhoneNotice>{noAnswer}</PhoneNotice></Show>
      <ReplyFooter desk={props.desk} messageID={message().id}/>
    </Show>
  </section>
}

function Message(props: PanelProps & { readonly message: RemoteMessageView; readonly continued: boolean; readonly unanswered: boolean }) {
  const desk = props.desk
  const message = () => props.message
  const user = () => { const row = message(); return row.kind === "user" ? row : undefined }
  const assistant = () => { const row = message(); return row.kind === "assistant" ? row : undefined }
  const shell = () => { const row = message(); return row.kind === "shell" ? row : undefined }
  const owned = () => user() || dotSteerDisplay(message())
  const target = () => ({ sessionID: desk.owner(), messageID: message().id, revision: desk.view()?.sourceEpoch })
  return <MarkdownLinkContext.Provider value={{ baseDirectory: () => desk.session()?.directory, onOpenFile: reference => openFile(desk, message().id, reference) }}>
    <div class="phone-message" data-kind={message().kind} data-prompt={owned() ? "" : undefined}>
      <Switch fallback={<MessageRow message={message} continued={props.continued}/>}>
        <Match when={user()}>{row => <Prompt {...props} message={row()}/>}</Match>
        <Match when={assistant()}>{row => <Reply {...props} message={row()}/>}</Match>
        <Match when={shell()}>{row => <div class="phone-shell" data-shell-id={row().shellID}>
          <button type="button" aria-label={`Inspect command ${row().command}`} onClick={() => props.go("tool", { ...target(), itemID: `shell:${row().id}` })}>
            <PhoneIcon name="terminal"/><code>{row().command}</code><small>{row().exit === undefined ? row().status : `Exit ${row().exit}`}</small>
          </button>
          <Show when={row().shellID} fallback={<Show when={row().output?.text}>{text => <pre tabindex="0" data-native-pan>{text()}</pre>}</Show>}>{id =>
            <ShellOutputSection shellID={id()} output={row().output} fetch={row().outputFetch} status={row().status}/>
          }</Show>
          <Show when={completedShell(row())}>
            <button type="button" class="phone-steps" aria-label="Activity" aria-description={row().command} aria-haspopup="dialog" data-status="success" onClick={() => props.showSheet("trace", { ...target(), shellID: row().shellID })}>
              <PhoneIcon name="check" size={17}/><span>1 command completed</span><PhoneIcon name="chevron-down" size={17}/>
            </button>
          </Show>
          <Show when={row().output?.truncated || (row().output?.text.length ?? 0) > 2048}><PhoneRow title="View full output" icon="terminal" onClick={() => props.go("tool", { ...target(), itemID: `shell:${row().id}` })}/></Show>
        </div>}</Match>
      </Switch>
      <Show when={user() || assistant() || shell()}><button class="phone-message__menu" data-message-menu type="button" aria-haspopup="dialog" aria-label="Message actions" onClick={() => props.showSheet("message", target())}><PhoneIcon name="more" size={17}/></button></Show>
    </div>
  </MarkdownLinkContext.Provider>
}

export function Earlier(props: { readonly desk: PhoneDesk; readonly read?: () => void }) {
  const history = () => props.desk.state().history
  const failed = () => history()?.status === "error"
  const loading = () => history()?.status === "loading"
  return <Show when={history()?.before || failed()}>
    <Show when={failed()}><PhoneNotice error>{history()?.error ?? "Earlier messages could not be loaded."}</PhoneNotice></Show>
    <PhoneRow title={loading() ? "Loading messages…" : failed() ? "Retry earlier messages" : "Load earlier messages"} icon="arrow-up" disabled={loading() || !props.desk.online()}
      onClick={() => { if (props.read) props.read(); else void props.desk.store.loadOlderMessages() }}/>
  </Show>
}

function Reader(props: PanelProps & { readonly sessionID: string }) {
  const desk = props.desk
  const nav = desk.nav
  const store = desk.store
  const source = nav.page()
  const view = desk.view
  const history = desk.remote.select(state => state.history)
  const detail = useDetail(props)
  const team = createMemo(() => selectedTeam(detail))
  const decisions = createMemo(() => view()?.id === props.sessionID ? props.reader.decisions() : [])
  const working = createMemo(() => sessionWorking(view()?.status, team()?.tasks ?? [], team()?.shells ?? []))
  const rows = createMemo<readonly TranscriptRow[]>((previous) => transcriptRows(view()?.messages ?? [], view()?.guardrailDecisions ?? [], previous, working(), history()?.gap), [])
  const unanswered = createMemo(() => unansweredID(view()?.messages ?? [], working()))
  const ids = createMemo(() => rows().map(row => row.id), [], { equals: sameKeys })
  const initial = source.anchor ?? (source.target.messageID ? { top: 0, key: source.target.messageID, callID: source.target.callID } : undefined)
  const [position, place] = createSignal(initial)
  const [mode, setMode] = createSignal<FollowIntent>(initial ? "reading" : "following")
  const following = () => mode() === "following"
  const follow = (value: boolean) => setMode(value ? "following" : "reading")
  const [scrolled, setScrolled] = createSignal(false)
  const [jumpSlot, setJumpSlot] = createSignal<HTMLElement>()
  const [problem, setProblem] = createSignal<string>()
  let list: HTMLOListElement | undefined
  let pane: HTMLElement | undefined
  let mounted = false
  let touchY: number | undefined
  let written: number | undefined
  let seek: TranscriptPosition | undefined
  let frame: number | undefined
  let reading: number | undefined
  let lastRead: string | undefined
  let settling = false
  const scroller = () => pane ??= list?.closest<HTMLElement>(".phone__scroll") ?? undefined
  const live = () => mounted && pane && pane.isConnected && source === nav.page() && props.sessionID === desk.current()
  const range = () => {
    const selection = document.getSelection()
    return selection && !selection.isCollapsed && selection.rangeCount && list && selection.getRangeAt(0).intersectsNode(list) ? selection.getRangeAt(0) : undefined
  }
  const write = (top: number) => {
    if (!pane) return
    virtual.write(pane, top)
    written = pane.scrollTop
    setScrolled(written > 1)
  }
  const pin = () => {
    if (!live() || !pane || !following() || position() || range()) return
    write(pane.scrollHeight - pane.clientHeight)
  }
  const virtual = createRowVirtualizer({
    list: () => list, scroller, keys: ids, overscan: 6,
    estimate: index => { const row = rows()[index]; return row?.kind === "message" ? row.message.kind === "shell" ? 110 : estimateRowHeight(row.message) : 62 },
    compensate: () => !following(), scrollEndThreshold: 1, useScrollendEvent: true, pinnedKey: () => position()?.key,
    layout: () => [history()?.before, history()?.status, problem()],
  })
  const rowFor = (id: string) => rows()[virtual.indexByKey().get(id) ?? -1]
  const element = (id: string) => list?.querySelector<HTMLElement>(`[data-message-id="${CSS.escape(id)}"]`)
  const remember = () => {
    reading = undefined
    if (!live() || !pane || !list || position()) return
    const screen = pane.getBoundingClientRect()
    const visible = following() ? undefined : [...list.children].find(child => {
      const rect = child.getBoundingClientRect()
      return rect.bottom > screen.top && rect.top < screen.bottom
    })
    const row = visible instanceof HTMLElement ? rowFor(visible.dataset.messageId ?? "") : undefined
    const id = row?.kind === "message" ? row.message.id : undefined
    if (id === lastRead && !following()) return
    lastRead = id
    store.readAt(id)
  }
  const measure = () => {
    if (reading === undefined) reading = requestAnimationFrame(remember)
  }
  const latest = () => batch(() => {
    if (frame !== undefined) cancelAnimationFrame(frame)
    frame = undefined
    settling = false
    seek = undefined
    place(undefined)
    follow(true)
    source.anchor = undefined
    setProblem(undefined)
    lastRead = undefined
    store.followLatest()
    pin()
  })
  const restore = () => {
    const wanted = position()
    if (!wanted || seek === wanted || !live() || !pane || !list || settling || !desk.state().history) return
    if (wanted.key && !virtual.indexByKey().has(wanted.key)) {
      if (history()?.status === "loading" || !desk.verified()) return
      const key = wanted.key.split(":")[0]
      seek = wanted
      if (!key?.startsWith("msg_")) {
        place(undefined)
        write(wanted.top)
        return
      }
      void store.openHistoryAt(key).then(found => {
        if (!live() || seek !== wanted || wanted !== position()) return
        seek = undefined
        if (found && virtual.indexByKey().has(wanted.key!)) return restore()
        setProblem("The original message could not be loaded. Search this conversation or return to the latest message.")
        place(undefined)
        write(wanted.top)
      })
      return
    }
    const matched = wanted === initial && wanted.key && wanted.key === source.target.messageID && !wanted.callID && wanted.offset === undefined
      ? rows().find(item => item.kind === "message" && !item.continued && item.message.id === wanted.key && messageReader(item.message)?.part?.match) : undefined
    const key = matched?.id ?? wanted.key
    const row = key ? element(key) : undefined
    if (key && !row) { virtual.reveal(key); return }
    const call = wanted.callID ? row?.querySelector<HTMLElement>(`[data-call-id="${CSS.escape(wanted.callID)}"]`) : undefined
    const target = call?.closest<HTMLElement>(".phone-steps") ?? (matched ? row?.querySelector<HTMLElement>(".message-parts__text mark") : undefined) ?? row
    const root = pane
    const drift = () => target ? target.getBoundingClientRect().top - root.getBoundingClientRect().top - (wanted.offset ?? 0) : wanted.top - root.scrollTop
    settling = true
    const adjust = (frames: number, stable: number) => {
      frame = undefined
      if (!live() || wanted !== position()) { settling = false; return }
      virtual.measureLayout()
      const delta = drift()
      const step = nextRestoreSettle({ drift: delta, frames, stable })
      if (step.write) write(root.scrollTop + delta)
      if (!step.done) { frame = requestAnimationFrame(() => adjust(frames - 1, step.stable)); return }
      settling = false
      if (wanted === initial && wanted.key && wanted.key === source.target.messageID && !source.focus && !nav.sheet() && (document.activeElement === document.body || document.activeElement === root)) {
        row?.querySelector<HTMLButtonElement>("[data-message-menu]")?.focus({ preventScroll: true })
      }
      place(undefined)
      measure()
    }
    adjust(12, 0)
  }
  const older = () => {
    if (!live() || !desk.online() || history()?.status === "loading" || !history()?.before && history()?.status !== "error") return
    follow(false)
    remember()
    void store.loadOlderMessages().then(() => { if (live()) measure() })
  }
  const beginning = async () => {
    if (!live() || position()) return
    follow(false)
    setProblem(undefined)
    const target = { top: 0 }
    seek = target
    place(target)
    const found = await store.openHistoryAt()
    if (!live() || seek !== target || position() !== target) return
    seek = undefined
    if (!found) {
      setProblem("The first messages could not be loaded. Check the connection and try again.")
      place(undefined)
      return
    }
    restore()
  }
  const scroll = () => {
    if (!live() || !pane) return
    setScrolled(pane.scrollTop > 1)
    if (virtual.writing() || position() || isProgrammaticScrollEcho(pane.scrollTop, written)) return
    written = undefined
    const distance = pane.scrollHeight - pane.scrollTop - pane.clientHeight
    if (shouldHoldScrollExit({ intent: mode(), distance, readingComponent: readingComponent() })) {
      measure()
      return
    }
    follow(!readingComponent() && followState(following(), { kind: "scroll", distance }))
    measure()
    if (pane.scrollTop < 96 && !following() && history()?.status === "idle") older()
  }
  const intent = (event: Event) => {
    if (position()) {
      if (frame !== undefined) cancelAnimationFrame(frame)
      frame = undefined
      settling = false
      if (seek) store.cancelHistoryJump()
      seek = undefined
      place(undefined)
    }
    written = undefined
    if (event instanceof TouchEvent) {
      const y = event.touches.length === 1 ? event.touches[0]?.clientY : undefined
      if (event.type === "touchmove" && y !== undefined && touchY !== undefined && y > touchY) setMode("leaving")
      touchY = y
    }
    if (event instanceof WheelEvent && event.deltaY < 0 && !event.ctrlKey && !event.metaKey) setMode("leaving")
    if (event instanceof KeyboardEvent && ["ArrowUp", "PageUp", "Home"].includes(event.key) && !(event.target instanceof HTMLElement && event.target.closest("input, textarea, select, [contenteditable='true'], [role='slider'], [role='combobox'], [role='listbox'], [role='menu']"))) setMode("leaving")
  }
  const readingComponent = () => document.activeElement?.closest("[data-component]")?.closest(".phone-transcript") === list
  const inspectComponent = () => {
    if (readingComponent()) follow(false)
  }
  const copy = (event: ClipboardEvent) => {
    const selection = range()
    if (!selection || !event.clipboardData || !list) return
    const text = transcriptSelectionText(selection, list)
    if (text === undefined) return
    event.preventDefault()
    event.clipboardData.setData("text/plain", text)
  }
  onMount(() => {
    const root = scroller()
    if (!root || !list) return
    setJumpSlot(root.closest(".phone")?.querySelector<HTMLElement>(".phone-jump-slot") ?? undefined)
    mounted = true
    if (following()) store.readAt(undefined)
    const observer = new ResizeObserver(() => {
      if (!live()) return
      if (following()) pin()
      else measure()
    })
    observer.observe(root)
    observer.observe(list)
    if (list.parentElement) observer.observe(list.parentElement)
    root.addEventListener("scroll", scroll, { passive: true })
    root.addEventListener("copy", copy)
    root.addEventListener("focusin", inspectComponent)
    const events = ["wheel", "touchstart", "touchmove", "keydown"]
    for (const name of events) root.addEventListener(name, intent, { passive: true })
    onCleanup(() => {
      mounted = false
      observer.disconnect()
      if (seek) store.cancelHistoryJump()
      if (reading !== undefined) cancelAnimationFrame(reading)
      if (frame !== undefined) cancelAnimationFrame(frame)
      root.removeEventListener("scroll", scroll)
      root.removeEventListener("copy", copy)
      root.removeEventListener("focusin", inspectComponent)
      for (const name of events) root.removeEventListener(name, intent)
    })
    queueMicrotask(() => { restore(); pin() })
  })
  createEffect(on([position, virtual.rendered, desk.verified, history], () => queueMicrotask(restore)))
  createEffect(on([ids, working, decisions], () => queueMicrotask(pin)))
  createEffect(on(() => desk.props.atelier.memory(props.sessionID).anchor, value => {
    if (!value) return
    follow(false)
    place(value)
  }, { defer: true }))
  createEffect(on(props.reader.evidence.follow, () => latest(), { defer: true }))
  createEffect(on(() => desk.state().generation, () => { if (!following() && live()) nav.remember() }, { defer: true }))
  createEffect(on(() => desk.verified(), current => {
    if (current && !following() && source.anchor && !position()) place(source.anchor)
  }, { defer: true }))
  return <>
    <Earlier desk={desk} read={older}/>
    <Show when={problem()}>{text => <PhoneNotice error>{text()}</PhoneNotice>}</Show>
    <Show when={!rows().length && !history()?.before && !decisions().length && !working()}>
      <Show when={desk.verified()} fallback={<PhoneNotice>Opening chat…</PhoneNotice>}><Welcome {...props}/></Show>
    </Show>
    <ol class="transcript phone-transcript" ref={list} aria-label="Conversation" style={{ "block-size": `${virtual.virtualizer.getTotalSize()}px` }}>
      <For each={virtual.rendered()}>{id => {
        const row = virtual.row(id)
        const item = createMemo<TranscriptRow>(previous => rowFor(id) ?? previous, untrack(() => rowFor(id))!)
        const message = () => { const value = item(); return value.kind === "message" ? value : undefined }
        const decision = () => { const value = item(); return value.kind === "decision" ? value.decision : undefined }
        return <li class="phone-transcript__row" data-message-id={id} data-source-message={message()?.message.id} data-index={row.index()} ref={row.measure} style={{ transform: `translateY(${row.top()}px)` }}>
          <Switch>
            <Match when={message()}>{part => <Message {...props} message={part().message} continued={part().continued} unanswered={unanswered() === part().message.id}/>}</Match>
            <Match when={decision()}>{value => <GuardrailDecisionRows decisions={[value()]}/>}</Match>
            <Match when={item().kind === "gap"}><PhoneRow title={history()?.gap?.failed ? "Retry missing messages" : "Load messages in between"} icon="arrow-down" disabled={history()?.status === "loading" || !desk.online()} onClick={() => void store.loadNewerMessages()}/></Match>
          </Switch>
        </li>
      }}</For>
    </ol>
    <PromptSlot nav={nav} view={view()} kind="activity"><TranscriptActivityRow visible={!nav.sheet()}/></PromptSlot>
    <Show when={decisions().length && decisions()[0]?.key !== nav.collapsedDecision()}>
      <section id="pending-requests" aria-label="Pending requests" tabindex="-1">
        <PendingRows phone={props} sessionID={props.sessionID} items={decisions()}/>
      </section>
    </Show>
    <Show when={jumpSlot()}>{slot => <Portal mount={slot()}>
      <div class="phone-latest">
        <Show when={!following()}><button type="button" aria-label="Jump to latest" onClick={latest}><PhoneIcon name="arrow-down"/>Latest</button></Show>
        <Show when={scrolled() || history()?.before}><button type="button" aria-label="Jump to top" disabled={!!position()} onClick={() => void beginning()}><PhoneIcon name="arrow-up"/></button></Show>
      </div>
    </Portal>}</Show>
  </>
}

function Welcome(props: PanelProps) {
  const desk = props.desk
  const workspace = () => desk.draftWorkspace()
  const room = () => desk.workspaces().find(row => row.id === workspace())
  return <div class="phone-welcome">
    <h2>New conversation</h2>
    <button type="button" aria-label="Switch workspace" aria-haspopup="dialog" onClick={() => props.showSheet("spaces")}>
      {[desk.workspaceName(workspace()), room()?.branch].filter(Boolean).join("  /  ") || desk.props.machine}<PhoneIcon name="chevron-down" size={15}/>
    </button>
  </div>
}

export function Focus(props: PanelProps) {
  const desk = props.desk
  return <Switch fallback={<NeedChat phone={props}/> }>
    <Match when={desk.nav.page().fresh}><Welcome {...props}/></Match>
    <Match when={desk.view()?.id} keyed>{id => <Reader {...props} sessionID={id}/>}</Match>
    <Match when={desk.owner()}><PhoneNotice>{desk.state().notice ?? "Opening chat…"}</PhoneNotice>
      <Show when={desk.state().history?.status === "error"}><PhoneRow title="Retry opening chat" icon="refresh" disabled={!desk.online()} onClick={() => void desk.store.reloadMessages()}/></Show>
      <Show when={desk.state().notice}><PhoneRow title="Choose a chat" icon="chat" onClick={() => desk.nav.reset("sessions")}/></Show>
    </Match>
  </Switch>
}
