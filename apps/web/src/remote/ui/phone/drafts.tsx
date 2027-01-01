import { batch, createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, Show, Switch } from "solid-js"
import { createDebouncer } from "@tanstack/solid-pacer"
import type { CatalogTarget, FileOption } from "../../catalog"
import { describeOutcome } from "../../outcome"
import { readPendingInputs, readProjectedMessage, visibleTranscriptMessages, type RemoteMessageView } from "../../projection"
import { appUpdate } from "../../../pwa/update"
import { messagePart } from "../../history-window"
import { readSessionInfo, type PendingMutation } from "../../store"
import { heldModelSwitch, heldSend, nextMessagePrediction, pendingTrayItems, recordedPrompt, standalonePlacement } from "../../view-model"
import { attachmentCapacitySummary, attachmentIsImage } from "../composer-attachment"
import { modelSelectionKey, optionsForTrigger, promptGenerateModes, queuedDraftDelivery, type ComposerOption, type PromptGenerateMode } from "../composer-logic"
import type { DraftSnapshot } from "../composer-memory"
import { formatPasteLabel } from "../paste-collapse"
import { useGoalStatus } from "../status-bar"
import { isManagedSubagent, readableSessionTitle } from "../team-model"
import { useDraftMention } from "./details/mention"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "./controls"
import type { PanelProps, PhoneDesk } from "./desk"
import { PageList } from "./details/paging"
import { Confirm, dateLabel, NeedChat, Pick, Search, SwitchRow } from "./details/shared"
import { visibleMessageText } from "./sessions"

const origin = (desk: PhoneDesk) => ({ sessionID: desk.session()?.id })
const snapshot = (desk: PhoneDesk) => desk.memory.snapshot(desk.target())
const hasDraft = (draft: DraftSnapshot) => !!(draft.text || draft.pastes.length || draft.context.attachments.length)
const subject = (desk: PhoneDesk) => desk.session() ? readableSessionTitle(desk.session()?.title) : desk.workspaceName(desk.draftWorkspace()) ?? "New conversation"
const summary = (draft: DraftSnapshot) => draft.text.trim().slice(0, 160) || draft.context.attachments[0]?.name || draft.pastes[0]?.text.slice(0, 160) || "Draft"
const held = (desk: PhoneDesk) => desk.state().mutations.filter(item => item.sessionID === desk.session()?.id && (item.kind === "prompt" || item.kind === "command") && (heldSend(item) || item.phase === "evidence" && item.state !== "sending"))
const shelf = (desk: PhoneDesk) => desk.memory.shelf().filter(item => item.key === desk.key())
const busy = (desk: PhoneDesk) => desk.memory.submitting().has(desk.key())
const delivery = (desk: PhoneDesk) => queuedDraftDelivery(desk.text(), desk.state().queuedPromptDrafts?.[desk.session()?.id ?? ""], desk.context().delivery ?? "steer")
const steady = (desk: PhoneDesk) => desk.liveScope() && desk.verified() && !busy(desk) && !standalonePlacement(desk.session()?.scope, desk.view()?.scope)
const preview = (item: PendingMutation) => item.kind === "command" ? `${item.label}${typeof item.input.arguments === "string" ? ` ${item.input.arguments}` : ""}` : typeof item.input.text === "string" ? recordedPrompt(item.input.text).text : item.label

function LocalFiles(props: PanelProps) {
  const desk = props.desk
  const preparing = () => busy(desk) || desk.memory.reading(desk.key())
  const [image, select] = createSignal<string>()
  let picker: HTMLInputElement | undefined
  const attachments = () => desk.context().attachments
  const selected = createMemo(() => attachments().find(item => item.id === image() && attachmentIsImage(item)))
  let owner: { readonly key: string; readonly current: () => boolean } | undefined
  const choose = async (field: HTMLInputElement) => {
    const opened = owner
    owner = undefined
    const files = Array.from(field.files ?? [])
    field.value = ""
    if (!files.length || !opened?.current() || opened.key !== desk.key() || preparing()) return
    const added = await desk.memory.addFiles(opened.key, files)
    if (added && opened.current() && opened.key === desk.key()) desk.toEditor()
  }
  const open = (images: boolean) => {
    const node = picker
    if (!node || preparing()) return
    owner = { key: desk.key(), current: desk.ticket() }
    node.accept = images ? "image/png,image/jpeg,image/webp,image/gif" : ""
    node.click()
  }
  const target = () => origin(desk)
  return <>
    <input type="file" hidden multiple ref={picker} aria-label="Choose local attachments" onChange={event => void choose(event.currentTarget)}/>
    <Show when={!props.sheet}><PhoneNotice>Only selected items go with the next message.</PhoneNotice></Show>
    <PhoneRow title="Workspace files" value="Browse" icon="folder" onClick={() => props.go("mention", { ...target(), itemID: "files" })}/>
    <Show when={props.sheet && desk.nav.page().id === "focus"}>
      <PhoneRow title="Browse machine files or folders" icon="folder" popup disabled={!desk.online() || preparing()}
        onClick={() => props.showSheet("attach", { ...target(), itemID: "paths", revision: String(desk.generation()) })}/>
    </Show>
    <PhoneRow title="Image" value="Choose" icon="file" disabled={preparing()} onClick={() => open(true)}/>
    <Show when={desk.session()}><PhoneRow title="Artifact" value="Browse" icon="layers" onClick={() => props.go("artifacts", target())}/></Show>
    <PhoneRow title="Mention" value="@" icon="at" onClick={() => props.go("mention", target())}/>
    <PhoneRow title="Paste text" value="Editor" icon="edit" onClick={() => props.go("editor", target())}/>
    <PhoneRow title="Attach files" value="This device" icon="paperclip" disabled={preparing()} onClick={() => open(false)}/>
    <PhoneRow title="More tools" icon="more" onClick={() => props.go("more", target())}/>
    <Show when={preparing()}><PhoneNotice>Preparing this message…</PhoneNotice></Show>
    <Show when={desk.memory.issue(desk.key())}>{issue => <PhoneNotice error>{issue()}</PhoneNotice>}</Show>
    <Show when={attachments().length && !props.sheet}>
      <PhoneSection title="Selected files"/>
      <PhoneNotice>{attachmentCapacitySummary(attachments())}</PhoneNotice>
      <For each={attachments()}>{item => <>
        <PhoneRow title={item.name} value={attachmentIsImage(item) ? "Preview" : `${item.size} bytes`} icon="paperclip" onClick={attachmentIsImage(item) ? () => select(image() === item.id ? undefined : item.id) : undefined}/>
        <Show when={selected()?.id === item.id}><img class="phone-draft-image" src={item.uri} alt={item.name}/></Show>
        <PhoneRow title={`Remove ${item.name}`} icon="minus" disabled={busy(desk)} onClick={() => desk.memory.update(desk.key(), { attachments: attachments().filter(file => file.id !== item.id) })}/>
      </>}</For>
    </Show>
  </>
}

function Mention(props: PanelProps) {
  const desk = props.desk
  const filesOnly = props.target.itemID === "files"
  const [text, change] = desk.nav.value("mention")
  const query = createMemo(() => text().trim().replace(/^@/, ""))
  const [files, setFiles] = createSignal<readonly FileOption[]>([])
  const [pending, setPending] = createSignal(false)
  const [error, report] = createSignal<string>()
  const [attempt, retry] = createSignal(0)
  const ready = () => !!desk.target() && desk.online() && !busy(desk) && (!desk.session() || desk.verified())
  const search = createDebouncer((target: CatalogTarget, value: string, current: () => boolean) => {
    void desk.store.findFiles(target, value, 50).then(result => {
      if (!current()) return
      setPending(false)
      if (result.status !== "ok") { report(result.message); return }
      setFiles(result.files)
    }, () => {
      if (!current()) return
      setPending(false)
      report("File search failed. Check the connection and retry.")
    })
  }, { wait: 220 })
  createEffect(on([desk.target, desk.scope, desk.online, query, attempt], () => {
    const target = desk.target()
    const term = query()
    setFiles([])
    report(undefined)
    setPending(false)
    if (!target || !desk.online() || !term) return
    let current = true
    setPending(true)
    search.maybeExecute(target, term, () => current)
    onCleanup(() => { current = false; search.cancel() })
  }))
  const options = createMemo(() => optionsForTrigger("@", query(), filesOnly ? undefined : desk.catalog(), files()))
  const add = useDraftMention(props)
  const insert = (item: ComposerOption) => {
    if (ready() && options().includes(item)) add(item)
  }
  const loadingCatalog = () => !filesOnly && desk.online() && !!desk.target() && (!desk.catalog() || desk.catalog()?.status === "loading")
  return <div aria-busy={pending() || loadingCatalog()}>
    <PhoneNotice>{filesOnly ? "Search for a workspace file. Choose its name to add it to the draft." : "Files, agents and resources"}</PhoneNotice>
    <Search label={filesOnly ? "Search workspace files" : "Search mentions"} value={text()} onChange={change}/>
    <Show when={!desk.target()}><PhoneRow title="Choose a workspace" icon="folder" popup onClick={() => props.showSheet("spaces")}/></Show>
    <Show when={desk.session() && filesOnly}><PhoneRow title="Browse workspace" value="Inspect" icon="folder" onClick={() => props.go("files", origin(desk))}/></Show>
    <Show when={!desk.online()}>
      <PhoneNotice>Reconnect to search and select files on this machine.</PhoneNotice>
      <PhoneRow title="Choose a machine" icon="devices" onClick={() => props.go("machines")}/>
    </Show>
    <Show when={pending()}><PhoneNotice>Searching files…</PhoneNotice></Show>
    <Show when={error()}>{message => <><PhoneNotice error>{message()}</PhoneNotice><PhoneRow title="Retry file search" icon="refresh" disabled={!ready()} onClick={() => retry(value => value + 1)}/></>}</Show>
    <Show when={!filesOnly && desk.online() && desk.catalog()?.status !== "ready" && desk.target()}>{target => <>
      <PhoneNotice error={!loadingCatalog()}>{loadingCatalog() ? "Checking agents and resources…" : desk.catalog()?.message ?? "Couldn’t read agents and resources from this machine."}</PhoneNotice>
      <Show when={!loadingCatalog()}><PhoneRow title="Refresh catalog" icon="refresh" disabled={!ready()} onClick={() => void desk.store.loadCatalog(target(), { refresh: true })}/></Show>
    </>}</Show>
    <PageList items={options()} fallback={<Show when={desk.online() && desk.target() && !pending() && !loadingCatalog() && !error() && (filesOnly ? query() : desk.catalog()?.status === "ready")}><PhoneNotice>No matching files, agents or references.</PhoneNotice></Show>}>{item => {
      const file = files().find(row => row.uri === item.uri && row.path === item.value)
      const type = item.kind === "agent" ? "Agent" : file ? file.kind === "file" ? "File" : "Folder" : item.uri?.startsWith("mcp:") ? "MCP" : "Reference"
      return <PhoneRow title={item.value} value={type} detail={item.description} icon={item.kind === "agent" ? "user" : file ? "file" : "at"} tone={item.kind === "agent" ? "note" : "tool"} disabled={!ready()} onClick={() => insert(item)}/>
    }}</PageList>
    <Show when={files().length === 50}><PhoneNotice>Showing up to 50 matches. Narrow the search to see other files.</PhoneNotice></Show>
  </div>
}

function More(props: PanelProps) {
  const desk = props.desk
  const target = () => origin(desk)
  const queued = () => delivery(desk) === "queue"
  const queueLocked = () => !!desk.text() && desk.text() === desk.state().queuedPromptDrafts?.[desk.session()?.id ?? ""]
  return <>
    <PhoneRow title="Edit prompt" value="Open" icon="edit" onClick={() => props.go("editor", target())}/>
    <PhoneRow title="Attach" value="Files" icon="paperclip" onClick={() => props.go("attach", target())}/>
    <PhoneRow title="Generate prompt" value="Draft" icon="sparkles" onClick={() => props.go("prompt", target())}/>
    <PhoneRow title="Suggested reply" icon="chat" onClick={() => props.go("suggest", target())}/>
    <PhoneRow title="Side chat" value="Open" icon="messages-square" onClick={() => props.go("side", target())}/>
    <PhoneRow title="Stashed drafts" value={String(shelf(desk).length)} icon="bookmark" onClick={() => props.go("stash", target())}/>
    <PhoneRow title="Goal" value={desk.view()?.autonomy?.goal?.status ?? "Open"} icon="target" onClick={() => props.go("goal", target())}/>
    <PhoneRow title="Meeting actions" value="Open" icon="audio-lines" onClick={() => props.go("meetmenu", target())}/>
    <PhoneRow title="Voice actions" value="Open" icon="microphone" onClick={() => props.go("voicemenu", target())}/>
    <Show when={desk.session()}>
      <PhoneSection title="Delivery"/>
      <SwitchRow title="Queue next message" value={queued()} disabled={busy(desk) || queueLocked()} onChange={value => desk.memory.update(desk.key(), { delivery: value ? "queue" : "steer" })}/>
      <Show when={queueLocked()}><PhoneNotice>This generated message will be queued. Edit its text to change delivery.</PhoneNotice></Show>
    </Show>
    <PhoneRow title="Pending prompts" icon="queue" onClick={() => props.go("pending", target())}/>
    <PhoneRow title="Recover draft" icon="refresh" value={held(desk).length ? String(held(desk).length) : undefined} onClick={() => props.go("retry", target())}/>
    <PhoneSection title="This workspace"/>
    <PhoneRow title="Models" icon="layers" value={desk.binding()?.selected()?.id} onClick={() => props.go("models", target())}/>
    <PhoneRow title="Agents" icon="user" value={desk.context().agent ?? desk.view()?.agent} onClick={() => props.go("agents", target())}/>
    <PhoneRow title="Skills" icon="sparkles" onClick={() => props.go("skills", target())}/>
    <PhoneRow title="Session terminal" icon="terminal" onClick={() => props.go("terminal", target())}/>
    <PhoneRow title="Context" icon="list" onClick={() => props.go("context", target())}/>
    <PhoneRow title="Chat location" icon="folder" value={desk.workspaceName(desk.draftWorkspace())} onClick={() => props.go("location", { ...target(), itemID: desk.draftWorkspace() })}/>
  </>
}

function Editor(props: PanelProps) {
  const desk = props.desk
  const [message, report] = createSignal<string>()
  const stash = () => {
    if (busy(desk) || !hasDraft(snapshot(desk))) return
    const value = snapshot(desk)
    if (!desk.memory.stash(desk.target(), { ...value, context: { ...value.context, delivery: delivery(desk) } })) { report("The 24 draft slots are full. Restore or discard a stashed draft first."); return }
    desk.memory.replace(desk.target())
    props.go("stash", origin(desk))
  }
  let field: HTMLTextAreaElement | undefined
  onMount(() => {
    const node = field!
    const key = desk.key()
    const selection = desk.memory.slots.recall(key, desk.text())
    if (selection) node.setSelectionRange(selection.start, selection.end, selection.direction)
    const remember = () => {
      if (key === desk.key() && node.value === desk.text()) desk.memory.slots.park(key, node.selectionStart, node.selectionEnd, node.selectionDirection)
    }
    node.addEventListener("select", remember)
    node.addEventListener("blur", remember)
    onCleanup(() => {
      node.removeEventListener("select", remember)
      node.removeEventListener("blur", remember)
    })
  })
  return <>
    <PhoneNotice>Edit your next message · {subject(desk)}</PhoneNotice>
    <label class="phone__field">Prompt<textarea ref={field} rows={7} aria-label="Prompt" value={desk.text()} disabled={busy(desk)} onInput={event => desk.edit(event.currentTarget.value)}/></label>
    <For each={snapshot(desk).pastes}>{paste => <PhoneRow title={formatPasteLabel(paste.lineCount)} icon="file-text" detail={paste.text.slice(0, 100)} value="Edit in chat" onClick={desk.toEditor}/>}</For>
    <PhoneRow title="Attach context" value={desk.context().attachments.length ? `${desk.context().attachments.length} files` : "Files"} icon="paperclip" onClick={() => props.go("attach", origin(desk))}/>
    <PhoneRow title="Stash draft" value="Save" icon="bookmark" disabled={!hasDraft(snapshot(desk)) || busy(desk)} onClick={stash}/>
    <Show when={message()}>{text => <><PhoneNotice error>{text()}</PhoneNotice><PhoneRow title="Stashed drafts" icon="bookmark" onClick={() => props.go("stash", origin(desk))}/></>}</Show>
    <PhoneRow title="Return to chat" value="Keep" icon="chat" onClick={desk.toEditor}/>
    <PhoneRow title="Discard local draft" value="Review" icon="trash" tone="danger" disabled={!hasDraft(snapshot(desk)) || busy(desk)} onClick={() => props.go("discard", { ...origin(desk), itemID: "local" })}/>
  </>
}

function Shelf(props: PanelProps) {
  const desk = props.desk
  const current = () => hasDraft(snapshot(desk))
  const [message, report] = createSignal<string>()
  const restore = (id: string) => {
    const saved = shelf(desk).find(item => item.id === id)
    if (!saved || busy(desk)) return
    if (current()) { report("Stash or clear your current draft before restoring this one."); return }
    batch(() => {
      desk.memory.replace(desk.target(), saved)
      desk.memory.drop(id)
    })
    desk.toEditor()
  }
  return <>
    <PhoneNotice>{subject(desk)} · Restore to the composer before sending. These drafts stay in this tab until you reload or leave the account.</PhoneNotice>
    <Show when={message()}>{text => <PhoneNotice error>{text()}</PhoneNotice>}</Show>
    <For each={shelf(desk)} fallback={<PhoneNotice>No stashed drafts for this conversation.</PhoneNotice>}>{item => <article class="phone__card" data-draft-id={item.id}>
      <strong>{summary(item)}</strong>
      <small>{[...item.context.attachments.map(file => file.name), ...item.pastes.map(paste => formatPasteLabel(paste.lineCount)), item.context.delivery === "queue" ? "Queue" : undefined].filter(Boolean).join(" · ")}</small>
      <PhoneRow title="Restore draft" icon="undo" tone="accent" disabled={busy(desk)} onClick={() => restore(item.id)}/>
      <PhoneRow title="Discard stashed draft" icon="trash" tone="danger" onClick={() => props.go("discard", { ...origin(desk), itemID: item.id })}/>
    </article>}</For>
    <PhoneRow title="Edit prompt" icon="edit" onClick={() => props.go("editor", origin(desk))}/>
  </>
}

type MemorySource = "repository" | "knowledge"

function Generate(props: PanelProps) {
  const desk = props.desk
  const sessionID = desk.session()!.id
  const suggest = props.id === "suggest"
  const command = suggest ? /^\/suggest(?:\s+|$)/ : /^\/prompt(?:\s+|$)/
  const original = desk.text()
  const slash = command.test(original)
  const [intent, setIntent] = desk.nav.value("intent", slash ? original.replace(command, "") : "")
  const [memory, setMemory] = createSignal<readonly MemorySource[]>([])
  const [mode, select] = createSignal<PromptGenerateMode>("start")
  const [pending, setPending] = createSignal(false)
  const [message, report] = createSignal<string>()
  const source = () => desk.view()?.messages.findLast(row => row.kind === "assistant" && row.completed !== undefined)?.id
  const modelKey = () => modelSelectionKey(desk.target(), desk.device(), desk.generation())
  const dismissed = () => desk.state().dismissedPredictions.find(item => item.sessionID === sessionID && item.scope === modelKey())?.source
  const candidate = createMemo(() => {
    const proposed = nextMessagePrediction(desk.view(), desk.text(), dismissed())
    return proposed && proposed.sessionID === sessionID && proposed.sourceMessageID === source() && steady(desk) && desk.view()?.status === "idle" ? proposed : undefined
  })
  const mutation = createMemo(() => desk.state().mutations.findLast(item => item.sessionID === sessionID && item.kind === (suggest ? "prediction" : "promptGenerate")))
  const blocked = () => !steady(desk) || pending() || mutation()?.state === "sending" || mutation()?.state === "unknown"
  const conflict = () => hasDraft(snapshot(desk)) && !(slash && desk.text() === original && !desk.context().parts.length && !desk.context().attachments.length && !snapshot(desk).pastes.length)
  const invalid = () => blocked() || conflict() || (!suggest ? !intent().trim() || intent().length > 4000 : !source() || desk.view()?.status !== "idle" || intent().length > 2000)
  const toggle = (source: MemorySource, checked: boolean) => setMemory(list => checked ? [...list, source] : list.filter(item => item !== source))
  const generate = async () => {
    if (invalid()) return
    const owns = desk.ticket()
    const target = desk.target()
    const key = desk.key()
    const before = desk.text()
    const account = desk.account()
    const device = desk.device()
    const release = desk.memory.reserve(key)
    if (!release) return
    setPending(true)
    report(undefined)
    if (slash && before) desk.edit("")
    const sameDraft = desk.memory.revisions.capture(sessionID)
    const request = suggest ? desk.store.requestPrediction({ memory: memory(), hint: intent().trim() || undefined })
      : desk.store.requestPromptGenerate({ mode: mode(), memory: memory(), intent: intent().trim() })
    const accepted = await request.finally(() => { setPending(false); release() })
    if (!accepted && before && account === desk.account() && device === desk.device() && desk.visible(sessionID) && sameDraft() && !desk.memory.text(target)) {
      if (desk.current() === sessionID) desk.memory.write(target, before)
      else desk.memory.stash(target, { text: before, context: desk.memory.context(key), pastes: [] })
    }
    if (!owns()) return
    if (!accepted) { report(mutation()?.detail ?? desk.state().notice ?? "No draft was returned. Check the model and try again."); return }
    if (!suggest) {
      desk.memory.slots.park(key, desk.text().length, desk.text().length)
      return props.go("editor", { sessionID })
    }
    report("Request accepted. The suggested reply will appear here when it arrives.")
  }
  const accept = () => {
    const item = candidate()
    const key = modelKey()
    if (!item || !key || blocked() || conflict()) return
    desk.store.dismissPrediction(sessionID, key, item.sourceMessageID)
    desk.edit(item.text)
    desk.toEditor()
  }
  return <>
    <PhoneNotice>{suggest ? "Generated only on request." : "Review the result before sending."} · {subject(desk)}</PhoneNotice>
    <Show when={suggest && candidate()}>{entry => <article class="phone__card"><p class="pd-prose">{entry().text}</p><PhoneButton disabled={blocked() || conflict()} onClick={accept}>Use draft</PhoneButton></article>}</Show>
    <Show when={suggest && (!source() || desk.view()?.status !== "idle")}><PhoneNotice>Wait for a completed reply in this chat before asking for a suggestion.</PhoneNotice></Show>
    <Show when={conflict()}><PhoneNotice>Stash or clear the current draft before generating a new one.</PhoneNotice><PhoneRow title="Edit prompt" icon="edit" onClick={() => props.go("editor", { sessionID })}/></Show>
    <fieldset disabled={pending()} class="phone-form">
      <label class="phone__field">{suggest ? "Hint (optional)" : "Intent"}<textarea rows={4} maxlength={suggest ? 2000 : 4000} aria-label={suggest ? "Hint" : "Intent"} value={intent()} onInput={event => setIntent(event.currentTarget.value)}/></label>
      <Show when={!suggest}><Pick title="Draft for" value={mode()} options={promptGenerateModes(true)} onChange={select}/></Show>
      <SwitchRow title="Repository memory" value={memory().includes("repository")} onChange={checked => toggle("repository", checked)}/>
      <SwitchRow title="Shared knowledge" value={memory().includes("knowledge")} onChange={checked => toggle("knowledge", checked)}/>
    </fieldset>
    <PhoneButton busy={pending()} disabled={invalid()} onClick={() => void generate()}>{suggest ? "Suggest reply" : "Generate draft"}</PhoneButton>
    <Show when={suggest}><PhoneRow title="Generate another draft" value="Edit intent" icon="edit" onClick={() => props.go("prompt", { sessionID })}/></Show>
    <Show when={mutation()?.detail ?? (!candidate() ? message() : undefined)}>{text => <PhoneNotice error={!!mutation()?.detail}>{text()}</PhoneNotice>}</Show>
    <Show when={!steady(desk)}><PhoneNotice>Open a connected workspace chat to generate a draft.</PhoneNotice></Show>
  </>
}

function Goals(props: PanelProps) {
  const desk = props.desk
  const id = desk.session()!.id
  const autonomy = () => desk.view()?.autonomy
  const status = useGoalStatus(desk.view)
  const current = status.goal
  const request = () => autonomy()?.goalRequest
  const running = status.goalActive
  const generating = status.generating
  const [pending, setPending] = createSignal(false)
  const [error, report] = createSignal<string>()
  const state = createMemo(() => JSON.stringify([desk.scope(), autonomy()?.revision, request()?.generation, current()?.text, current()?.status]))
  const original = state()
  const [confirm, review] = createSignal<string>()
  const mutation = () => desk.state().mutations.findLast(item => item.kind === "goal" && item.sessionID === id)
  const blocked = () => !steady(desk) || !autonomy() || pending() || mutation()?.state === "sending" || mutation()?.state === "unknown"
  const desired = () => status.requestLabel() ? status.requestText() : current()?.text
  const [goal, setGoal] = desk.nav.value("goal", desired())
  const [criteria, define] = desk.nav.value("criteria")
  const objective = () => [goal().trim(), ...(criteria().trim() ? [`Success criteria:\n${criteria().trim()}`] : [])].join("\n\n")
  const stale = () => props.id === "setgoal" && (original !== state() || props.target.revision !== undefined && props.target.revision !== state())
  const disabled = () => blocked() || stale() || !goal().trim() || generating() || running() && objective() === current()?.text
  const save = async () => {
    if (disabled()) return
    const owns = desk.ticket()
    setPending(true)
    const submitted = await desk.store.setGoal(objective()).finally(() => setPending(false))
    if (!owns()) return
    if (!submitted) { report(desk.state().notice ?? "The goal could not be requested."); return }
    if (desk.nav.visit().stack.some(page => page.id === "goal")) desk.nav.previous("goal")
    else props.go("goal", { sessionID: id })
  }
  const stop = async () => {
    if (blocked() || !confirm() || confirm() !== state() || !running() && !generating()) return
    setPending(true)
    await desk.store.stopGoal().finally(() => { setPending(false); review(undefined) })
  }
  const work = () => desk.state().todos?.filter(task => task.status !== "cancelled") ?? []
  return <>
    <PhoneNotice>{subject(desk)} · {props.id === "setgoal" ? "Define an observable finish condition." : running() ? "Active" : current()?.status ?? "No active goal"}</PhoneNotice>
    <Show when={status.requestLabel()}>{label => <PhoneNotice error={!status.busy()}>{label()} · {status.requestText()}</PhoneNotice>}</Show>
    <Show when={status.acceptedLabel()}>{label => <p class="pd-detail">{label()}</p>}</Show>
    <Show when={mutation()?.state !== "sending" || mutation()?.input.goal === null ? mutation() : undefined}>{entry => <PhoneNotice error={entry().state !== "sending"}>{entry().state === "sending" ? `${entry().label}…` : entry().detail ?? "The change could not be confirmed. Review the current goal."}</PhoneNotice>}</Show>
    <Show when={!autonomy() || !steady(desk)}><PhoneNotice>Check this chat’s goal on the connected machine before making changes.</PhoneNotice></Show>
    <Show when={props.id === "setgoal"} fallback={<>
      <Show when={current()}>{value => <article class="phone__card"><strong>Outcome</strong><p class="pd-prose">{status.terminalLabel() ?? value().text}</p>
        <small>Iteration {value().iteration} · No progress {value().noProgress} / {value().maxNoProgress}</small>
        <Show when={value().phase}><span>{value().phase} {value().wait}</span></Show>
        <Show when={value().failure}>{failure => <PhoneNotice error>{failure().class} · {failure().unit} · {failure().count}</PhoneNotice>}</Show>
      </article>}</Show>
      <Show when={work().length}><PhoneSection title={`${work().filter(task => task.status === "completed").length} of ${work().length} tasks complete`}/>
        <PageList items={work()}>{task => <PhoneRow title={task.content} detail={task.priority} value={task.status === "completed" ? "Done" : task.status === "in_progress" ? "Running" : "Pending"} icon={task.status === "completed" ? "check" : "list"} tone={task.status === "completed" ? "success" : "info"}/>}</PageList>
      </Show>
      <PhoneRow title="Edit goal" value={current() ? "Change" : "Set"} icon="edit" onClick={() => props.go("setgoal", { sessionID: id, revision: state() })}/>
      <Show when={confirm()} fallback={<Show when={running() || generating()}><PhoneRow title={generating() ? "Cancel goal request" : "Stop goal"} icon="stop" tone="danger" value="Review" disabled={blocked()} onClick={() => review(state())}/></Show>}>
        <Confirm title={generating() ? "Cancel goal request?" : "Stop this goal?"} submit={generating() ? "Cancel request" : "Stop goal"} disabled={blocked() || confirm() !== state()} busy={pending()} onConfirm={() => void stop()} onCancel={() => review(undefined)}>
          <p>{subject(desk)} · {generating() ? request()?.text : current()?.text}</p><Show when={confirm() !== state()}><PhoneNotice error>The goal changed. Review it again.</PhoneNotice></Show>
        </Confirm>
      </Show>
    </>}>
      <label class="phone__field">Goal<textarea rows={4} aria-label="Goal" value={goal()} onInput={event => setGoal(event.currentTarget.value)}/></label>
      <label class="phone__field">Success criteria<textarea rows={3} aria-label="Success criteria" value={criteria()} onInput={event => define(event.currentTarget.value)}/></label>
      <Show when={running()}><PhoneNotice>Saving replaces the active goal. It does not change permissions.</PhoneNotice></Show>
      <Show when={stale()}><PhoneNotice error>The goal or connection changed. Review the latest goal before saving.</PhoneNotice></Show>
      <PhoneButton busy={pending()} disabled={disabled()} onClick={() => void save()}>Save goal</PhoneButton>
      <Show when={error()}>{message => <PhoneNotice error>{message()}</PhoneNotice>}</Show>
    </Show>
  </>
}

function SideList(props: PanelProps) {
  const desk = props.desk
  const id = desk.session()!.id
  const team = createMemo(() => desk.state().team?.rootID === id ? desk.state().team : undefined)
  const chats = createMemo(() => team()?.sideChats.filter(item => desk.visible(item.id)) ?? [])
  const [note, report] = desk.nav.value("sideResult")
  const [busy, setBusy] = createSignal(false)
  const [unknown, setUnknown] = desk.nav.value("sideUnknown")
  const disabled = () => busy() || !steady(desk) || !!unknown() || team()?.sideChatStatus !== "ready" || !!team()?.refreshing
  const open = (thread: string) => props.go("btw", { sessionID: thread, itemID: id })
  const create = async () => {
    if (disabled()) return
    const owns = desk.ticket()
    setBusy(true)
    report("")
    const result = await desk.store.createSideChat().finally(() => setBusy(false))
    if (result.status === "unknown") setUnknown("check")
    if (!owns()) return
    if (result.status !== "ok") { report(result.message); return }
    open(result.sessionID)
  }
  return <div class="session-tool-page">
    <PhoneNotice>{subject(desk)} · The main run continues independently.</PhoneNotice>
    <Show when={desk.session()?.parentID}>{parent => <PhoneRow title="Open parent chat" icon="chat" onClick={() => props.openSession(parent())}/>}</Show>
    <Show when={!desk.session()?.parentID}>
      <Show when={props.target.itemID && !chats().some(item => item.id === props.target.itemID)}><PhoneNotice error>This thread isn’t in the current list. Check older side chats.</PhoneNotice></Show>
      <PageList items={chats()}>{chat => <PhoneRow title={readableSessionTitle(chat.title)} icon="chat" detail={dateLabel(chat.updatedAt)} onClick={() => open(chat.id)}/>}</PageList>
      <Show when={team()?.sideChatNext}><PhoneRow title="Older side chats" icon="history" disabled={!steady(desk) || team()?.sideChatLoading} onClick={() => void desk.store.loadMoreSideChats()}/></Show>
      <Show when={team()?.sideChatStatus === "ready"} fallback={<PhoneNotice>{!desk.online() ? "Reconnect to check side chats." : team()?.sideChatStatus === "unsupported" ? "Update YCoding on the connected machine to use side chats." : team()?.sideChatStatus === "error" ? "The side-chat list could not be read." : "Reading side chats…"}</PhoneNotice>}>
        <Show when={!chats().length}><PhoneNotice>No side chats in this conversation.</PhoneNotice></Show>
      </Show>
      <Show when={note()}><PhoneNotice error>{note()}</PhoneNotice></Show>
      <Show when={unknown() || team()?.sideChatStatus === "error"}><PhoneRow title="Check side chats" icon="refresh" disabled={!desk.online()} onClick={() => void desk.store.reloadMessages()}/></Show>
      <PhoneRow title="New side chat" icon="plus" tone="accent" disabled={disabled()} onClick={() => void create()}/>
    </Show>
  </div>
}

function Thread(props: PanelProps & { readonly idOfChat: string }) {
  const desk = props.desk
  const chat = () => desk.session()!
  const id = props.idOfChat
  const main = chat().parentID
  const [selected, select] = desk.nav.value("reply")
  const messages = createMemo(() => visibleTranscriptMessages(desk.view()?.messages ?? []).filter(row => (row.kind === "assistant" || row.kind === "user") && !!visibleMessageText(row)))
  const reply = () => messages().find(row => row.id === selected())
  const transfer = () => {
    const message = reply()
    if (!main || !message || !desk.visible(main) || chat().parentID !== main || chat().agent !== "btw" || chat().id !== id || !steady(desk)) return
    desk.returnText(main, id, visibleMessageText(message))
  }
  return <>
    <PhoneNotice>{subject(desk)} · Private to this thread</PhoneNotice>
    <Show when={desk.state().history?.before}><PhoneRow title="Earlier messages" icon="history" disabled={!desk.verified() || desk.state().history?.status === "loading"} onClick={() => void desk.store.loadOlderMessages()}/></Show>
    <PageList items={messages().toReversed()} fallback={<PhoneNotice>No messages in this thread yet.</PhoneNotice>}>{row => <article data-message-id={row.id} class="phone__card">
      <strong>{row.kind === "user" ? "You" : "YCoding"}</strong><small>{"created" in row ? dateLabel(row.created) : undefined}</small>
      <p class="pd-prose">{visibleMessageText(row)}</p>
      <PhoneRow title={row.id === selected() ? "Selected" : "Choose message"} icon={row.id === selected() ? "check" : "chat"} onClick={() => select(row.id)}/>
    </article>}</PageList>
    <PhoneRow title="Reply in side chat" icon="chat" value="Open" onClick={() => props.openSession(id)}/>
    <PhoneRow title="Send to main draft" value="Review" icon="edit" disabled={!reply() || !steady(desk) || !main || !desk.visible(main)} onClick={transfer}/>
    <Show when={main && desk.visible(main)}><PhoneRow title="Open parent chat" icon="chat" onClick={() => props.openSession(main!)}/></Show>
  </>
}

type PendingUser = Extract<RemoteMessageView, { kind: "user" }>
type PendingReview = { row: PendingUser; scope: string; action: "edit" | "remove" | "steer" }

function Pending(props: PanelProps) {
  const desk = props.desk
  const [review, select] = createSignal<PendingReview>()
  const [draft, edit] = createSignal("")
  const [sending, submit] = createSignal(false)
  const [sent, setSent] = createSignal(false)
  const [error, report] = createSignal<string>()
  const scope = () => JSON.stringify([desk.scope(), desk.view()?.sourceEpoch])
  const unadmitted = createMemo(() => new Set(desk.state().mutations.filter(item => item.kind === "prompt" || item.kind === "command").map(item => item.id)))
  const rows = createMemo(() => {
    const messages = desk.view()?.messages ?? []
    const visible = new Set(pendingTrayItems(messages, unadmitted()).map(item => item.id))
    return messages.filter((row): row is PendingUser => row.kind === "user" && visible.has(row.id))
  })
  const chosen = () => rows().find(item => item.id === props.target.messageID)
  const heldHere = () => held(desk).filter(item => !props.target.messageID || item.id === props.target.messageID)
  const blocked = () => sending() || !steady(desk)
  const stale = (check: PendingReview) => !rows().some(row => row.id === check.row.id && row.editRevision === check.row.editRevision && row.text === check.row.text) || scope() !== check.scope
  const open = (row: PendingUser, action: PendingReview["action"]) => {
    if (blocked() || review() || !rows().includes(row)) return
    report(undefined)
    setSent(false)
    edit(action === "edit" ? row.text : "")
    select({ row, scope: scope(), action })
  }
  const close = () => {
    if (sending()) return
    select(undefined)
    report(undefined)
    edit("")
  }
  const save = async (check: PendingReview) => {
    if (blocked() || sent() || review() !== check || stale(check)) return
    const { id, editRevision } = check.row
    if (check.action === "edit" && (!draft().trim() || draft() === check.row.text || editRevision === undefined)) return
    const valid = desk.ticket()
    setSent(true)
    submit(true)
    report(undefined)
    const result = await (check.action === "edit" ? desk.store.editPendingInput(id, editRevision!, draft()) : desk.store.settlePendingInput(check.action, id))
      .catch(() => "The change was not confirmed. Review the queue before trying again.").finally(() => submit(false))
    if (!valid()) return
    if (result) { report(result); return }
    close()
    props.notify(check.action === "edit" ? "Edit saved." : check.action === "steer" ? "Steer requested." : "Prompt withdrawn.")
  }
  const stash = (row: PendingUser) => {
    if (!row.text.trim() || !rows().includes(row)) return
    if (!desk.memory.stash(desk.target(), { text: row.text, context: { delivery: "queue", parts: [], attachments: [] }, pastes: [] })) { report("The 24 draft slots are full. Restore or discard an earlier draft."); return }
    props.go("stash", origin(desk))
    props.notify("Text stashed. The original is still queued.")
  }
  onCleanup(appUpdate.holdWhile(() => !!review() && (sending() || !!draft() && draft() !== review()?.row.text)))
  return <>
    <PhoneNotice>{subject(desk)} · Pending prompts wait for this chat to go idle.</PhoneNotice>
    <Show when={!steady(desk)}><PhoneNotice>Reconnect to the original chat and review the queue before making changes.</PhoneNotice></Show>
    <Show when={error()}>{message => <PhoneNotice error>{message()}</PhoneNotice>}</Show>
    <Show when={review()} keyed fallback={<>
      <Show when={props.target.messageID && !chosen() && !heldHere().length}><PhoneNotice>That message is no longer in the editable queue.</PhoneNotice></Show>
      <PageList items={chosen() ? [chosen()!] : rows()} fallback={<Show when={!heldHere().length}><PhoneNotice>{desk.verified() ? "No queued prompts in this conversation." : "Waiting for the pending queue…"}</PhoneNotice></Show>}>{row => <article class="phone__card" data-pending-id={row.id}>
        <strong>Queued · {dateLabel(row.created)}</strong><p class="pd-prose">{recordedPrompt(row.text).text}</p>
        <For each={row.attachments}>{file => <small>{file.name}</small>}</For>
        <PhoneRow title="Edit pending message" icon="edit" disabled={blocked() || row.editRevision === undefined} onClick={() => open(row, "edit")}/>
        <PhoneRow title="Steer now" icon="send" disabled={blocked()} onClick={() => open(row, "steer")}/>
        <PhoneRow title="Stash pending text" value="Copy" icon="bookmark" disabled={busy(desk) || !row.text.trim()} onClick={() => stash(row)}/>
        <PhoneRow title="Withdraw" value="Review" icon="trash" tone="danger" disabled={blocked()} onClick={() => open(row, "remove")}/>
      </article>}</PageList>
      <Show when={props.target.messageID && rows().length}><PhoneRow title="All queued prompts" icon="queue" onClick={() => props.go("pending", origin(desk))}/></Show>
      <For each={heldHere()}>{item => <PhoneRow title="Recover draft" icon="refresh" detail={preview(item)} value={item.state === "unknown" ? "Check" : "Not sent"} onClick={() => props.go("retry", { ...origin(desk), itemID: item.id })}/>}</For>
    </>}>{check => <section data-pending-id={check.row.id}>
      <Show when={stale(check) && !sending()}><PhoneNotice error>This prompt changed or left the queue. Copy any edits before closing.</PhoneNotice></Show>
      <Show when={check.action === "edit"} fallback={<Confirm title={check.action === "remove" ? "Withdraw this prompt?" : "Steer with this prompt?"} submit={check.action === "remove" ? "Withdraw prompt" : "Steer now"} disabled={blocked() || sent() || stale(check)} busy={sending()} onCancel={close} onConfirm={() => void save(check)}>
        <p>{recordedPrompt(check.row.text).text}</p><p>{check.action === "remove" ? "Remove only this message from the queue. The local draft stays here." : "Deliver this message at the next step instead of waiting for the chat to go idle."}</p>
      </Confirm>}>
        <label class="phone__field">Pending message<textarea ref={field => queueMicrotask(() => { if (field.isConnected && review() === check) field.focus() })} aria-label="Pending message" rows={6} value={draft()} readonly={sending()} onInput={event => { edit(event.currentTarget.value); setSent(false) }}/></label>
        <PhoneButton disabled={blocked() || stale(check) || sent() || !draft().trim() || draft() === check.row.text} busy={sending()} onClick={() => void save(check)}>Save edit</PhoneButton>
        <PhoneButton tone="secondary" disabled={sending()} onClick={close}>Cancel</PhoneButton>
      </Show>
    </section>}</Show>
    <PhoneRow title="Stashed drafts" icon="bookmark" value={String(shelf(desk).length)} onClick={() => props.go("stash", origin(desk))}/>
    <PhoneRow title="Return to chat" icon="chat" onClick={desk.toEditor}/>
  </>
}

function Discard(props: PanelProps) {
  const desk = props.desk
  const itemID = props.target.itemID
  const key = desk.key()
  const active = itemID === "local"
  const original = snapshot(desk)
  const revision = desk.memory.revisions.capture(desk.session()?.id ?? key)
  const saved = shelf(desk).find(item => item.id === itemID)
  const pending = held(desk).find(item => item.id === itemID)
  const valid = () => {
    if (busy(desk) || key !== desk.key()) return false
    if (pending) return held(desk).includes(pending)
    if (saved) return shelf(desk).includes(saved)
    const visible = snapshot(desk)
    return active && revision() && hasDraft(original) && original.text === visible.text && original.context === visible.context && original.pastes === visible.pastes
  }
  const discard = () => {
    if (!valid()) return
    if (pending) desk.store.dismissMutation(pending.id)
    if (saved) desk.memory.drop(saved.id)
    if (active) desk.memory.replace(desk.target())
    if (saved) props.back()
    else desk.toEditor()
  }
  return <Show when={active || pending || saved} fallback={<>
    <PhoneNotice>Choose the draft to discard.</PhoneNotice>
    <PhoneRow title="Edit prompt" icon="edit" onClick={() => props.go("editor", origin(desk))}/>
    <PhoneRow title="Stashed drafts" icon="bookmark" onClick={() => props.go("stash", origin(desk))}/>
    <Show when={held(desk).length}><PhoneRow title="Recover draft" icon="refresh" onClick={() => props.go("retry", origin(desk))}/></Show>
  </>}>
    <Confirm title="Discard this draft?" submit="Discard" disabled={!valid()} onCancel={props.back} onConfirm={discard}>
      <strong>{subject(desk)}</strong><p>{pending ? preview(pending) : summary(saved ?? original)}</p>
      <p>{pending ? "Remove this local copy. This cannot stop or withdraw a message already accepted on the machine." : "The unsent local text and its attachments will be cleared."}</p>
      <Show when={!valid()}><PhoneNotice error>This draft changed. Cancel and select the current draft.</PhoneNotice></Show>
    </Confirm>
  </Show>
}

function Recovery(props: PanelProps & { readonly item: PendingMutation }) {
  const desk = props.desk
  const item = props.item
  const [checking, setChecking] = createSignal(false)
  const [checked, record] = createSignal<string>()
  const [message, report] = createSignal<string>()
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  const receipt = desk.memory.receipts.get(item.id)
  const original = () => held(desk).includes(item) && item.sessionID === desk.session()?.id
  const source = () => JSON.stringify([desk.scope(), desk.view()?.sourceEpoch, desk.store.selectionFence()])
  const needsCheck = item.state === "unknown"
  const ready = () => !checking() && steady(desk) && original()
  const reviewed = () => !needsCheck || checked() === source()
  const check = async () => {
    const scope = desk.remote.scope()
    if (!scope || !ready()) return
    const start = source()
    const valid = desk.ticket()
    const current = () => valid() && start === source() && original() && !controller.signal.aborted && desk.verified()
    setChecking(true)
    record(undefined)
    report(undefined)
    const request = { sessionID: item.sessionID, signal: controller.signal, timeoutMs: 5000 }
    const read = async () => {
      const result = await desk.store.link.request(scope, "session.get", request)
      if (!current()) return
      if (result.status !== "ok") { report(describeOutcome(result, "Chat check")); return }
      const session = typeof result.value === "object" && result.value ? readSessionInfo(Reflect.get(result.value, "data")) : undefined
      if (!session || session.id !== item.sessionID || session.archived || session.removed || session.parentID !== desk.session()?.parentID || session.scope !== "bound") { report("The chat could not be verified. Check its location and status."); return }
      const pending = await desk.store.link.request(scope, "session.pending.list", request)
      if (!current()) return
      if (pending.status !== "ok") { report(describeOutcome(pending, "Queued messages")); return }
      const queue = readPendingInputs(pending.value, item.sessionID)
      if (!queue) { report("The queue could not be verified. No retry was sent."); return }
      const accepted = async () => {
        record(undefined)
        report("The machine already has this message. Nothing was sent again.")
        await desk.store.reloadMessages()
        if (valid()) props.notify("Found the original message on this machine.")
      }
      if (queue.some(row => row.id === item.id)) return accepted()
      const history = await desk.store.link.request(scope, "session.message", { ...request, input: { messageID: item.id, maxBytes: 65536, limit: messagePart } })
      if (!current()) return
      if (history.status === "ok") {
        const value = history.value
        const row = typeof value === "object" && value ? readProjectedMessage(Reflect.get(value, "data")) : undefined
        if (row?.id !== item.id || row.kind !== "user" && row.kind !== "synthetic") { report("The machine returned a different message. No retry was sent."); return }
        return accepted()
      }
      if (history.status !== "failed" || history.error.code !== "not_found") { report(describeOutcome(history, "Message check")); return }
      if (heldModelSwitch(item) && item.requestedModel && !session.model) { report("The machine did not return the current model. Check Models before retrying."); return }
      record(start)
      report(heldModelSwitch(item) && item.requestedModel ? `No message found. Current model: ${session.model?.providerID} / ${session.model?.id}. Review the requested model before retrying.` : "No matching message in the queue or history. A retry will use the same message ID.")
    }
    await read().catch(() => { if (current()) report("The machine could not confirm delivery. No retry was sent.") }).finally(() => setChecking(false))
  }
  const retry = async () => {
    if (!ready() || !reviewed()) return
    const valid = desk.ticket()
    setChecking(true)
    record(undefined)
    await desk.store.retryMutation(item.id).finally(() => setChecking(false))
    if (valid() && !desk.state().mutations.some(row => row.id === item.id)) desk.toEditor()
  }
  const restore = () => {
    if (!ready() || needsCheck || !receipt || hasDraft(snapshot(desk))) return
    batch(() => {
      desk.memory.replace(desk.target(), receipt)
      desk.store.dismissMutation(item.id)
    })
    desk.toEditor()
  }
  return <article class="phone__card" data-mutation-id={item.id}>
    <strong>{item.label} · {needsCheck ? "Not confirmed" : "Not sent"}</strong>
    <p class="pd-prose">{preview(item)}</p>
    <For each={receipt?.context.attachments}>{file => <small>{file.name}</small>}</For>
    <Show when={item.requestedModel}>{model => <small>{[model().providerID, model().id, model().variant, model().profile].filter(Boolean).join(" · ")}</small>}</Show>
    <Show when={item.detail}><PhoneNotice error>{item.detail}</PhoneNotice></Show>
    <Show when={item.phase === "evidence"}><PhoneNotice>Retry checks the original references. Review them again before sending an edited draft.</PhoneNotice></Show>
    <Show when={needsCheck}><PhoneRow title="Check delivery" icon="refresh" disabled={!ready()} onClick={() => void check()}/></Show>
    <Show when={message()}><PhoneNotice>{message()}</PhoneNotice></Show>
    <PhoneRow title="Retry submission" icon="send" tone="accent" disabled={!ready() || !reviewed()} onClick={() => void retry()}/>
    <Show when={receipt && !needsCheck}>
      <Show when={hasDraft(snapshot(desk))}><PhoneNotice>Stash your current draft before editing this one.</PhoneNotice></Show>
      <PhoneRow title="Return to composer" value="Edit" icon="edit" disabled={!ready() || hasDraft(snapshot(desk))} onClick={restore}/>
    </Show>
    <PhoneRow title="Discard local draft" value="Review" tone="danger" icon="trash" disabled={checking()} onClick={() => props.go("discard", { ...origin(desk), itemID: item.id })}/>
  </article>
}

function Recover(props: PanelProps) {
  const desk = props.desk
  const entries = createMemo(() => held(desk).filter(item => !props.target.itemID || item.id === props.target.itemID))
  return <>
    <PhoneNotice>{subject(desk)}</PhoneNotice>
    <Show when={!steady(desk)}><PhoneNotice>Reconnect to this chat before retrying.</PhoneNotice></Show>
    <PageList items={entries()} fallback={<PhoneNotice>{props.target.itemID ? "This submission is no longer on hold. Review the conversation." : "No messages are on hold for this chat."}</PhoneNotice>}>{entry => <Recovery {...props} item={entry}/>}</PageList>
    <PhoneRow title="Edit prompt" icon="edit" onClick={() => props.go("editor", origin(desk))}/>
    <PhoneRow title="Pending prompts" icon="queue" onClick={() => props.go("pending", origin(desk))}/>
    <PhoneRow title="Return to chat" icon="chat" onClick={desk.toEditor}/>
  </>
}

export function ComposerPages(props: PanelProps) {
  const desk = props.desk
  const local = ["attach", "editor", "mention", "more", "stash", "discard"].includes(props.id)
  const destination = () => {
    const session = desk.session()
    if (props.target.sessionID && props.target.sessionID !== session?.id) return undefined
    if (session && !session.archived && !session.removed && !isManagedSubagent(session)) return desk.key()
    return local && !desk.owner() && (desk.nav.page().fresh || desk.target()) ? desk.key() : undefined
  }
  return <Show when={destination()} keyed fallback={<NeedChat phone={props} reason="Choose a writable chat on this machine to continue."/>}>{_key => <Switch>
    <Match when={props.id === "attach"}><LocalFiles {...props}/></Match>
    <Match when={props.id === "editor"}><Editor {...props}/></Match>
    <Match when={props.id === "mention"}><Mention {...props}/></Match>
    <Match when={props.id === "more"}><More {...props}/></Match>
    <Match when={props.id === "prompt" || props.id === "suggest"}><Generate {...props}/></Match>
    <Match when={props.id === "goal" || props.id === "setgoal"}><Goals {...props}/></Match>
    <Match when={props.id === "stash"}><Shelf {...props}/></Match>
    <Match when={props.id === "discard"}><Discard {...props}/></Match>
    <Match when={props.id === "pending"}><Pending {...props}/></Match>
    <Match when={props.id === "retry"}><Recover {...props}/></Match>
    <Match when={props.id === "btw" && desk.session()?.parentID && desk.session()?.agent === "btw" && (!props.target.itemID || props.target.itemID === desk.session()?.parentID)}><Thread {...props} idOfChat={desk.session()!.id}/></Match>
    <Match when={props.id === "side" || props.id === "btw"}><SideList {...props}/></Match>
  </Switch>}</Show>
}
