import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, Show, Switch } from "solid-js"
import { remoteSessionActionEligibilityReason, validSessionForkMessageID, validSessionRenameTitle, type RemoteSessionAction } from "../../../../../shared/src/remote/session-actions"
import type { RemoteMessageView } from "../../projection"
import type { SessionInfoView } from "../../store"
import { assistantCopyText, sessionProjectLabel, userMessageDisplay } from "../../view-model"
import { answerProse } from "../intelligent/answer"
import { readableSessionTitle } from "../team-model"
import { PhoneButton, PhoneNotice, PhoneRow } from "./controls"
import type { PanelProps } from "./desk"
import { PageList } from "./details/paging"
import { Confirm, dateLabel, saveFile, SwitchRow } from "./details/shared"
import { ExportFailure, transcriptExport, type ExportAttachment, type ExportFormat } from "./transcript-export"

type Result = { readonly status: "ok" | "failed" | "unknown"; readonly message: string }

function sessionActions(props: PanelProps, id: string) {
  const desk = props.desk
  const session = () => desk.row(id)
  const title = () => readableSessionTitle(session()?.title)
  const identity = () => {
    const value = session()
    return JSON.stringify([desk.account(), desk.device(), desk.generation(), id, value?.directory, value?.workspaceID, value?.projectID, value?.parentID])
  }
  const initial = identity()
  const [busy, setBusy] = createSignal(false)
  const [message, setMessage] = createSignal<string>()
  const [unknown, setUnknown] = createSignal(false)
  const stale = () => !desk.liveScope() || initial !== identity() || !session() || !desk.visible(id)
  const blocked = (action: RemoteSessionAction) => {
    if (stale()) return "The selection changed. Choose this chat again."
    if (!desk.online()) return "Connect to this machine to change the session."
    if (desk.state().sessionRowsStale && id !== desk.current()) return "Wait for the chat list to refresh."
    if (unknown()) return "Check the current chat list before trying again."
    const row = session()!
    const child = desk.state().team?.tasks.find(task => task.sessionID === id)?.parentID
    return remoteSessionActionEligibilityReason(action, { scope: row.scope, parentID: row.parentID ?? child,
      running: row.running === true || desk.state().sessionStatus?.running.has(id) || desk.view()?.id === id && desk.view()?.status === "running" })
  }
  const disabled = (action: RemoteSessionAction) => busy() || !!blocked(action)
  const fail = (result: Result) => {
    setMessage(result.message)
    setUnknown(result.status === "unknown")
  }
  const run = async (action: RemoteSessionAction, submit: () => Promise<Result>, notice?: string) => {
    if (disabled(action)) return
    setBusy(true)
    setMessage(undefined)
    const valid = desk.ticket()
    const result = await submit().finally(() => setBusy(false))
    if (!valid()) return
    if (result.status !== "ok") return fail(result)
    props.back()
    if (notice) props.notify(notice)
  }
  const archive = async (removed: boolean) => {
    if (disabled("archive")) return
    const owner = desk.account()
    const device = desk.device()
    const current = desk.nav.page()
    const overlay = desk.nav.sheet()
    const label = title()
    setBusy(true)
    setMessage(undefined)
    const result = await desk.store.archiveSession(id, true, { removed }).finally(() => setBusy(false))
    if (device !== desk.device() || owner !== desk.account() || !desk.visible(id)) return
    if (result.status !== "ok") {
      if (current === desk.nav.page() && overlay === desk.nav.sheet()) return fail(result)
      return props.notify(result.message, true)
    }
    desk.nav.discard(id)
    if (current === desk.nav.page()) desk.nav.reset("sessions")
    if (desk.nav.page().id === "sessions") desk.nav.notify(removed ? `Removed ${label} from this workspace.` : `Archived ${label}.`, false, id)
  }
  const erase = async () => {
    if (disabled("remove")) return
    const device = desk.device()
    const owner = desk.account()
    setBusy(true)
    const pending = desk.store.deleteSession(id)
    if (desk.nav.page().id === "delete") desk.nav.reset("sessions")
    const result = await pending
    if (owner !== desk.account() || device !== desk.device()) return
    if (result.status !== "ok" && !desk.state().mutations.some(item => item.sessionID === id && item.kind === "remove")) props.notify(result.message, true)
  }
  return { desk, id, session, title, stale, busy, setBusy, message, setMessage, unknown, fail, blocked, disabled, run, archive, erase }
}

type Action = ReturnType<typeof sessionActions>
type ActionProps = PanelProps & { readonly action: Action }

function Manage(props: ActionProps) {
  const action = props.action
  const desk = action.desk
  const target = { sessionID: action.id }
  const pinned = () => action.session()?.pinnedAt !== undefined
  const pin = () => {
    const next = !pinned()
    return action.run(next ? "pin" : "unpin", () => desk.store.pinSession(action.id, next), next ? "Chat pinned." : "Chat unpinned.")
  }
  return <>
    <Show when={!props.sheet}><PhoneNotice>{action.title()} · {desk.props.machine}</PhoneNotice></Show>
    <Show when={action.session()?.archived} fallback={<>
      <PhoneRow title="Rename" value="Edit" icon="edit" disabled={action.disabled("rename")} onClick={() => props.go("rename", target)}/>
      <PhoneRow title="Fork from a message" value="Choose" icon="git-fork" disabled={action.disabled("fork")} onClick={() => props.go("fork", target)}/>
      <PhoneRow title="Share" value="Private" icon="external" onClick={() => props.go("share", target)}/>
      <PhoneRow title="Move" value="Location" icon="folder" disabled={action.disabled("move")} onClick={() => props.go("move", target)}/>
      <PhoneRow title="Export" value="Markdown" icon="download" onClick={() => props.go("export", target)}/>
      <PhoneRow title={pinned() ? "Unpin" : "Pin"} icon="pin" disabled={action.disabled(pinned() ? "unpin" : "pin")} onClick={() => void pin()}/>
      <PhoneRow title="Archive" value="Undo available" icon="archive" disabled={action.disabled("archive")} onClick={() => void action.archive(false)}/>
      <PhoneRow title="Remove from workspace" value="Local" icon="minus" disabled={action.disabled("archive")} onClick={() => props.go("unlink", target)}/>
    </>}>
      <PhoneRow title="Restore chat" icon="undo" disabled={action.disabled("unarchive")} onClick={() => void action.run("unarchive", () => desk.store.restoreSession(action.id), "Chat restored.")}/>
    </Show>
    <PhoneRow title="Delete permanently" value="Review" icon="trash" tone="danger" disabled={action.disabled("remove")} onClick={() => props.go("delete", target)}/>
    <Show when={action.blocked("move")}>{reason => <PhoneNotice>{reason()}</PhoneNotice>}</Show>
  </>
}

function Rename(props: ActionProps) {
  const action = props.action
  const original = action.session()!.title
  const [title, setTitle] = action.desk.nav.value("title", original)
  const changed = () => original !== action.session()?.title
  const blocked = () => action.disabled("rename") || !validSessionRenameTitle(title()) || title().trim() === original.trim() || changed()
  const save = () => {
    if (blocked()) return
    void action.run("rename", () => action.desk.store.renameSession(action.id, title().trim()), "Title saved.")
  }
  return <form onSubmit={event => { event.preventDefault(); save() }}>
    <PhoneNotice>Only this session title changes.</PhoneNotice>
    <label class="phone__field">Title<input aria-label="Session title" value={title()} disabled={action.busy()} autocomplete="off" onInput={event => setTitle(event.currentTarget.value)} /></label>
    <Show when={changed()}><PhoneNotice error>The title changed on this machine. Reopen Rename to review the new title.</PhoneNotice></Show>
    <Show when={!validSessionRenameTitle(title())}><PhoneNotice>Enter a title of up to 256 characters without control characters.</PhoneNotice></Show>
    <PhoneButton type="submit" busy={action.busy()} disabled={blocked()}>Save title</PhoneButton>
  </form>
}

export function visibleMessageText(message: RemoteMessageView) {
  if (message.kind === "user") return userMessageDisplay(message).text
  if (message.kind === "assistant") return answerProse(assistantCopyText(message))
  if (message.kind === "shell") return message.command
  if (message.kind === "notice" || message.kind === "system") return message.text
  return ""
}

function Fork(props: ActionProps) {
  const action = props.action
  const desk = action.desk
  const sessionID = action.id
  const selected = () => desk.view()?.id === sessionID && desk.verified()
  const rows = createMemo(() => selected() ? desk.view()?.messages.filter(row => validSessionForkMessageID(row.id) && (row.kind === "assistant" && row.completed !== undefined || row.kind === "user" && row.state !== "pending" || row.kind === "shell" && row.completed !== undefined)).toReversed() : [])
  return <>
    <PhoneNotice>Choose where the new conversation begins. The selected message and everything after it stay in the original chat.</PhoneNotice>
    <PhoneRow title="Latest reply" icon="git-fork" detail={action.title()} disabled={action.disabled("fork")} onClick={() => props.go("newfork", { sessionID, itemID: "latest" })}/>
    <Show when={selected()} fallback={<PhoneNotice>Open this chat to see its earlier messages.</PhoneNotice>}>
      <For each={rows()}>{message => <PhoneRow title={visibleMessageText(message).trim().slice(0, 160) || message.id} detail={`Before · ${"created" in message ? dateLabel(message.created) : message.id}`} icon="history" disabled={action.disabled("fork")} onClick={() => props.go("newfork", { sessionID, messageID: message.id })}/>}</For>
      <Show when={desk.state().history?.before}><PhoneRow title="Load earlier messages" icon="arrow-up" disabled={desk.state().history?.status === "loading"} onClick={() => void desk.store.loadOlderMessages()}/></Show>
    </Show>
  </>
}

function NewFork(props: ActionProps) {
  const action = props.action
  const desk = action.desk
  const [title, setTitle] = desk.nav.value("forkTitle", `${action.title().slice(0, 246)} · Copy`)
  const [created, setCreated] = desk.nav.value("forkID")
  const [uncertain, setUncertain] = desk.nav.value("forkUnknown")
  const boundary = props.target.messageID
  const latest = props.target.itemID === "latest"
  const source = () => desk.view()?.id === action.id ? desk.view()?.messages.find(row => row.id === boundary) : undefined
  const valid = () => latest && !boundary || !!source() && !!boundary && validSessionForkMessageID(boundary) && desk.verified()
  const blocked = () => action.disabled(created() ? "rename" : "fork") || !!uncertain() || !validSessionRenameTitle(title()) || !created() && !valid()
  const create = async () => {
    if (blocked()) return
    action.setBusy(true)
    action.setMessage(undefined)
    const owns = desk.ticket()
    const label = title().trim()
    if (!created()) {
      const outcome = await desk.store.forkSession(action.id, boundary)
      if (outcome.status !== "ok" || !outcome.sessionID || outcome.sessionID === action.id) {
        if (outcome.status !== "failed") setUncertain(outcome.message || "Check the chat list for the new fork.")
        action.fail(outcome)
        action.setBusy(false)
        return
      }
      setCreated(outcome.sessionID)
    }
    const id = created()
    if (!owns() || !desk.visible(id)) { action.setBusy(false); return }
    const renamed = await desk.store.renameSession(id, label).finally(() => action.setBusy(false))
    if (renamed.status === "unknown") setUncertain(renamed.message)
    if (!owns()) return
    if (renamed.status !== "ok") {
      action.fail({ status: renamed.status, message: `The fork exists, but its title was not confirmed. ${renamed.message}` })
      return
    }
    desk.nav.created(id)
  }
  return <form onSubmit={event => { event.preventDefault(); void create() }}>
    <PhoneNotice>The original conversation stays available.</PhoneNotice>
    <PhoneRow title={action.title()} detail={latest ? "Latest reply" : source() ? `Before: ${visibleMessageText(source()!).slice(0, 180) || boundary}` : "Choose a message in the original chat."} icon="git-fork"/>
    <label class="phone__field">Fork title<input aria-label="Fork title" value={title()} disabled={action.busy()} autocomplete="off" onInput={event => setTitle(event.currentTarget.value)}/></label>
    <Show when={!valid() && !created()}><PhoneRow title="Choose a message" icon="history" onClick={() => props.go("fork", { sessionID: action.id })}/></Show>
    <Show when={uncertain()}>{error => <PhoneNotice error>{error()}</PhoneNotice>}</Show>
    <PhoneButton type="submit" busy={action.busy()} disabled={blocked()}>{created() ? "Save fork title" : "Create fork"}</PhoneButton>
    <Show when={created() && !action.busy()}><PhoneRow title="Open the existing fork" detail={created()} icon="chat" onClick={() => desk.nav.created(created())}/></Show>
  </form>
}

function Move(props: ActionProps) {
  const action = props.action
  const desk = action.desk
  const [choice, setChoice] = createSignal<string>()
  const current = () => action.session() && desk.sessionWorkspace(action.session()!)
  const destinations = () => desk.state().sessionGroups
  const chosen = () => destinations().find(row => row.id === choice() && row.id !== current())
  const move = async () => {
    const target = chosen()
    if (!target) return
    await action.run("move", () => desk.store.moveSession(action.id, target.id), `Moved to ${desk.workspaceName(target.id) ?? target.directory}.`)
  }
  return <>
    <PhoneNotice>{action.blocked("move") ?? `Pick a destination for ${action.title()} on ${desk.props.machine}.`}</PhoneNotice>
    <For each={destinations()}>{row => <PhoneRow title={desk.workspaceName(row.id) ?? row.directory} detail={row.directory} icon="folder" tone="tool" value={row.id === current() ? "Current" : row.id === choice() ? "Selected" : row.branch}
      disabled={row.id === current() || action.disabled("move")} onClick={() => setChoice(row.id)}/>}</For>
    <PhoneRow title="Add workspace" icon="folder-plus" onClick={() => props.go("directory")}/>
    <Show when={chosen()}>{item => <>
      <PhoneNotice>Move {action.title()} to {item().directory}?</PhoneNotice>
      <PhoneButton disabled={action.disabled("move")} onClick={() => void move()}>Move session</PhoneButton>
    </>}</Show>
  </>
}

function Review(props: ActionProps) {
  const action = props.action
  const desk = action.desk
  const deleting = props.id === "delete"
  const disabled = () => action.blocked(deleting ? "remove" : "archive")
  const original = action.session()!
  const changed = () => action.session()?.title !== original.title || action.session()?.archived !== original.archived || action.session()?.removed !== original.removed
  const scope = () => [desk.props.machine, original.directory ?? sessionProjectLabel(original), original.id].join(" · ")
  return <Confirm title={readableSessionTitle(original.title)} submit={deleting ? "Delete session" : "Remove here"} busy={action.busy()} disabled={!!disabled() || changed()} onCancel={props.back} onConfirm={() => {
    if (!disabled() && !changed()) void (deleting ? action.erase() : action.archive(true))
  }}>
    <p>{scope()}</p>
    <p>{deleting ? "This session, its child sessions and their recorded history will be removed everywhere. This cannot be undone." : "Hide this session in the current workspace. History remains available elsewhere. Restore it from Removed."}</p>
    <Show when={deleting}><p>Independent forks are not removed.</p></Show>
    <Show when={disabled() || changed()}><p role="alert">{disabled() ?? "The chat changed. Review the current version before continuing."}</p></Show>
  </Confirm>
}

function Export(props: ActionProps) {
  const action = props.action
  const desk = action.desk
  const sharing = props.id === "share"
  const target = props.target
  const [include, setInclude] = createSignal(false)
  const [link, setLink] = createSignal<string>()
  const [files, setFiles] = createSignal<readonly ExportAttachment[]>()
  const [pruned, setPruned] = createSignal(false)
  const [transfer, setTransfer] = createSignal<{ controller: AbortController; label: string }>()
  const selected = createMemo(() => target.messageID ? desk.view()?.messages.find(row => row.id === target.messageID) : undefined)
  const unavailable = createMemo(() => {
    if (action.stale() || action.session()?.archived || action.session()?.removed || desk.state().deletedSessionIDs?.includes(action.id)) return "Choose this chat again from Chats."
    if (!desk.online()) return "Reconnect to the machine to read this chat."
    const view = desk.view()
    if (!desk.verified() || !desk.account() || !view?.sourceEpoch || view.id !== action.id || view.watermark === undefined || view.incomplete) return "Waiting for the machine to verify this chat…"
    if (view.archived || view.removed || target.revision && target.revision !== view.sourceEpoch) return "Choose this chat again from Chats."
    const row = selected()
    if (target.messageID && (!row || target.shellID && (row.kind !== "shell" || row.shellID !== target.shellID))) return "The selected message changed. Choose it again in Focus."
    if (!target.messageID && !view.messages.length && !desk.state().history?.before) return "Open a chat with messages to continue."
    return undefined
  })
  const blocked = () => !!transfer() || !!unavailable()
  const binding = createMemo(() => {
    const session = desk.session()
    const view = desk.view()
    return JSON.stringify([desk.scope(), desk.store.selectionFence(), view?.sourceEpoch, view?.watermark, view?.revert?.messageID,
      session?.directory, session?.workspaceID, session?.projectID, session?.parentID, session?.scope, session?.title, action.title(), unavailable()])
  })
  const revoke = () => {
    const url = link()
    if (url) URL.revokeObjectURL(url)
    setLink(undefined)
  }
  const cancel = () => {
    transfer()?.controller.abort()
    setTransfer(undefined)
  }
  onCleanup(() => { cancel(); revoke() })
  createEffect(on([binding, desk.nav.sheet], () => {
    const reading = !!transfer()
    cancel()
    revoke()
    setFiles(undefined)
    setPruned(false)
    action.setMessage(reading ? "The chat changed. Check the conversation and try again." : undefined)
  }, { defer: true }))
  const run = (format: ExportFormat, original?: ExportAttachment) => {
    const session = desk.session()
    const scope = desk.remote.scope()
    const view = desk.view()
    if (blocked() || link() || !scope || session?.id !== action.id || !view?.sourceEpoch || view.watermark === undefined || original && !files()?.includes(original)) return
    const controller = new AbortController()
    const ticket = desk.ticket()
    const key = binding()
    const fence = desk.store.selectionFence()
    const current = () => ticket() && key === binding() && fence === desk.store.selectionFence() && transfer()?.controller === controller && !controller.signal.aborted
    const source = { session, scope, epoch: view.sourceEpoch, watermark: view.watermark, revert: view.revert, changes: view.capturedChanges,
      selected: selected(), link: desk.store.link, signal: controller.signal }
    setTransfer({ controller, label: original ? "Reading the original file…" : format === "files" ? "Finding attachments…" : "Preparing the transcript…" })
    action.setMessage(undefined)
    const read = async () => {
      if (original) {
        const data = await desk.store.loadAttachmentFile({ deviceID: scope.deviceID, sessionID: action.id, ...original.file }, controller.signal)
        if (current() && files()?.includes(original)) saveFile(data, original.file.name)
        return
      }
      const result = await transcriptExport(source, format, include(), visibleMessageText)
      if (!current()) return
      setPruned(result.pruned)
      if (result.files) { setFiles(result.files); return }
      if (sharing) { setLink(URL.createObjectURL(result.blob)); return }
      saveFile(result.blob, `${action.title()}.${format}`)
    }
    void read().catch((error: unknown) => {
      if (!current()) return
      action.setMessage(error instanceof ExportFailure ? error.message : original ? "Could not download this attachment. Try again." : "Could not prepare the transcript. Try again.")
    }).finally(() => {
      if (transfer()?.controller === controller) setTransfer(undefined)
    })
  }
  return <>
    <PhoneNotice>{sharing ? "Review the audience and included files." : "Choose an output format."} {target.messageID ? "Only the selected message is included." : "Includes retained messages, queued prompts and shell output."}</PhoneNotice>
    <Show when={sharing}><PhoneRow title="Visibility" value="Private" detail="Only in this browser. No one is granted access." icon="shield"/></Show>
    <SwitchRow title="Include artifacts" value={include()} disabled={!!transfer()} onChange={next => { revoke(); setInclude(next) }}/>
    <Show when={include()}><PhoneNotice>Includes file and artifact names, not their contents.</PhoneNotice></Show>
    <Show when={unavailable()}>{reason => <PhoneNotice>{reason()}</PhoneNotice>}</Show>
    <Show when={pruned()}><PhoneNotice>Earlier messages are no longer stored on the machine.</PhoneNotice></Show>
    <Show when={sharing} fallback={<>
      <PhoneRow title="Markdown" value=".md" icon="download" disabled={blocked()} onClick={() => run("md")}/>
      <PhoneRow title="Plain text" value=".txt" icon="download" disabled={blocked()} onClick={() => run("txt")}/>
      <PhoneRow title="Structured data" value=".json" icon="download" disabled={blocked()} onClick={() => run("json")}/>
      <PhoneRow title="Single attachment" value={files() ? "Hide" : "Choose"} icon="paperclip" disabled={blocked()} onClick={() => files() ? setFiles(undefined) : run("files")}/>
      <Show when={files()}>{items => <PageList items={items()} fallback={<PhoneNotice>No attachments in these messages.</PhoneNotice>}>{item =>
        <PhoneRow title={item.file.name} detail={`${item.pending ? "Queued · " : ""}${dateLabel(item.created)} · ${item.file.mime} · ${item.file.bytes} bytes`}
          description={`${item.messageID} · Attachment ${item.index + 1} · ${item.file.bytes} bytes`} icon="paperclip" disabled={blocked()} onClick={() => run("files", item)}/>
      }</PageList>}</Show>
    </>}>
      <Show when={link()} fallback={<PhoneRow title="Create preview link" value="Local" icon="external" disabled={blocked()} onClick={() => run("txt")}/>}>
        {url => <><a class="pd-link" href={url()} aria-label="Open preview" target="_blank" rel="noopener noreferrer">Open preview</a><PhoneButton tone="secondary" onClick={revoke}>Revoke link</PhoneButton></>}
      </Show>
    </Show>
    <Show when={transfer()}>{status => <><PhoneNotice>{status().label}</PhoneNotice><PhoneButton tone="secondary" onClick={cancel}>Cancel</PhoneButton></>}</Show>
  </>
}

function Selected(props: PanelProps & { readonly idForAction: string }) {
  const action = sessionActions(props, props.idForAction)
  return <>
    <Switch>
      <Match when={props.id === "manage"}><Manage {...props} action={action}/></Match>
      <Match when={props.id === "rename"}><Rename {...props} action={action}/></Match>
      <Match when={props.id === "move"}><Move {...props} action={action}/></Match>
      <Match when={props.id === "fork"}><Fork {...props} action={action}/></Match>
      <Match when={props.id === "newfork"}><NewFork {...props} action={action}/></Match>
      <Match when={props.id === "share" || props.id === "export"}><Export {...props} action={action}/></Match>
      <Match when={props.id === "delete" || props.id === "unlink"}><Review {...props} action={action}/></Match>
    </Switch>
    <Show when={action.message()}>{error => <PhoneNotice error>{error()}</PhoneNotice>}</Show>
    <Show when={action.unknown() || action.stale()}><PhoneRow title="Check the session list" icon="refresh" onClick={() => { action.desk.store.refreshSessions(); action.desk.nav.reset("sessions") }}/></Show>
  </>
}

export function SessionActions(props: PanelProps) {
  const desk = props.desk
  const id = props.target.sessionID
  const selected = () => id && desk.row(id)?.id
  const summary = (item: SessionInfoView) => [sessionProjectLabel(item), dateLabel(item.updatedAt)].join(" · ")
  const choose = (item: SessionInfoView) => {
    if (!desk.visible(item.id)) return
    if (props.id === "manage") props.showSheet("manage", { sessionID: item.id })
    else props.go(props.id === "newfork" ? "fork" : props.id, { sessionID: item.id })
  }
  return <Show when={selected()} keyed fallback={<>
    <PhoneNotice>{id ? "This session is not available in the current list. Choose it again from Chats." : "Choose the chat you want to manage."}</PhoneNotice>
    <Show when={!id}><For each={desk.state().sessions.filter(item => !item.parentID && !item.removed && !item.archived && desk.visible(item.id))}>
      {item => <PhoneRow title={readableSessionTitle(item.title)} detail={summary(item)} icon="chat" popup={props.id === "manage"} disabled={desk.state().sessionRowsStale} onClick={() => choose(item)}/>}
    </For></Show>
    <PhoneRow title="Open chats" icon="sessions" onClick={() => desk.nav.reset("sessions")}/>
  </>}>{sessionID => <Selected {...props} idForAction={sessionID}/>}</Show>
}
