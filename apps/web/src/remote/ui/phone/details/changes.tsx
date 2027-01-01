import { validSessionForkMessageID } from "@ycoding-ai/remote"
import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, Show, Switch, type Signal } from "solid-js"
import { filePathParts, parseUnifiedPatch, summarizeFileChanges, type DiffLine } from "../../../file-change-diff"
import { describeOutcome } from "../../../outcome"
import { revertReport } from "../../../presentation/revert-report"
import { ToolInvocation } from "../../../presentation/tool-invocation"
import { dotSteerDisplay, readCapturedChangesPage, readSnapshot, readStagedRevert, type RemoteMessageView, type SessionView } from "../../../projection"
import type { RemoteStore } from "../../../store"
import { userMessageDisplay } from "../../../view-model"
import { highlightCode } from "../../code-highlight"
import { collectCopyableDiff, type DiffFileEntry, type RevisionKind } from "../../diff-compare"
import { evidenceAt, evidenceReference, resultComponent, type EvidenceItem } from "../../evidence-model"
import { EvidenceSource, type Line } from "../../evidence-source"
import { computePatchHash } from "../../focus-changes"
import { promptUnits } from "../../prompt-units"
import { reconcileReviewMarks, type FileReviewAction } from "../../review-changes-panel"
import { readBranchHeads, readRevisionDiff } from "../../revision-diff"
import { isManagedSubagent } from "../../team-model"
import { resolveFileReference } from "../../transcript-links"
import type { PhoneProps, PhoneTarget } from "../contract"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import { wrapDiff } from "./display"
import { PageList } from "./paging"
import { Confirm, dateLabel, NeedChat, Pick, SwitchRow, useDetail } from "./shared"

const revisions = [{ id: "captured", label: "Captured" }, { id: "working", label: "Working" }, { id: "branch", label: "Branch" }] as const
const pathKey = (file: DiffFileEntry) => JSON.stringify([file.path, file.placementMessageID])
const delta = (file: DiffFileEntry) => file.files.some(part => part.unavailable) ? "Partial diff" : `+${file.additions}  −${file.deletions}`
const revisionsFor = (files: readonly DiffFileEntry[]) => files.map(file => [pathKey(file), computePatchHash(file)])
const identity = (sessionID: string, file: DiffFileEntry): PhoneTarget => ({ sessionID, file: file.path, messageID: file.placementMessageID, revision: computePatchHash(file) })
const refreshed = new WeakMap<RemoteStore, { scope: string; original: SessionView["capturedChanges"]; files: readonly DiffFileEntry[] }>()

type ToolChange = { file: DiffFileEntry; group: DiffFileEntry; target: PhoneTarget; event: EvidenceItem }

export function toolChanges(event: EvidenceItem, view: SessionView, groups: SessionView["capturedChanges"], gap?: string): ToolChange[] {
  const tool = event.tool
  const messageID = event.node.messageID
  if (!tool?.callID || !messageID || event.shortened || event.session !== view.id || event.epoch !== view.sourceEpoch || !groups?.length) return []
  const calls = ToolInvocation.list({ type: "tool", id: tool.callID, name: tool.name, state: tool })
  if (new Set(calls.map(call => call.id)).size !== calls.length) return []
  const edits = calls.flatMap(call => {
    if (call.status !== "completed" || !["edit", "write", "patch", "apply_patch"].includes(call.name)) return []
    const result = call.structured
    if (!result || typeof result !== "object" || !("files" in result) || !Array.isArray(result.files)) return []
    return result.files.flatMap((item: unknown) => {
      if (!item || typeof item !== "object" || !("file" in item) || typeof item.file !== "string" || !item.file ||
        !("patch" in item) || typeof item.patch !== "string" || !item.patch) return []
      return [{ path: item.file, diff: item.patch, call }]
    })
  })
  if (!edits.length) return []
  const start = view.messages.findIndex(row => row.id === messageID)
  if (view.messages[start]?.kind !== "assistant") return []
  let placement = messageID
  for (let index = start + 1; index < view.messages.length; index++) {
    const row = view.messages[index]!
    if (row.kind === "user" && row.state !== "pending") break
    if (row.kind === "oversized" || view.messages[index - 1]?.id === gap) return []
    if (row.kind === "assistant") placement = row.id
  }
  const placed = new Map<string, DiffFileEntry | undefined>()
  for (const group of groups) {
    if (group.placementMessageID === placement) placed.set(group.path, placed.has(group.path) ? undefined : group)
  }
  const byPath = new Map<string, Set<string>>()
  for (const edit of edits) {
    const seen = byPath.get(edit.path) ?? new Set<string>()
    if (seen.has(edit.diff)) return []
    seen.add(edit.diff)
    byPath.set(edit.path, seen)
  }
  return edits.flatMap(edit => {
    const group = placed.get(edit.path)
    if (!group) return []
    const patches = group.files.filter(part => !part.unavailable && part.path === edit.path && part.diff === edit.diff)
    const patch = patches.length === 1 ? patches[0] : undefined
    if (!patch) return []
    const file = group.files.length === 1 ? group : { ...group, files: [patch], status: patch.status, additions: patch.additions, deletions: patch.deletions }
    const revision = JSON.stringify([event.epoch, messageID, tool.callID, tool.name, tool.started, tool.completed, edit.call.id, edit.call.name, computePatchHash({ ...file, placementMessageID: messageID })])
    const target = { sessionID: event.session, messageID, callID: tool.callID, itemID: event.node.id, file: file.path, revision }
    return [{ file, group, target, event }]
  })
}

function useChanges(phone: PhoneProps) {
  const detail = useDetail(phone)
  const store = detail.remote.store
  const view = detail.view
  const session = () => view()?.id
  const scope = createMemo(() => JSON.stringify([detail.scope(), session(), view()?.sourceEpoch]))
  const changes = createMemo(() => phone.reader.changesView(JSON.stringify([detail.state().generation, detail.state().activeDeviceID, session()])))
  const resident = createMemo(() => view()?.capturedChanges)
  const units = createMemo(() => promptUnits(view()?.messages ?? [], view()?.status))
  const [version, setVersion] = createSignal(0)
  const files = createMemo(() => {
    version()
    const cache = refreshed.get(store)
    if (cache && cache.scope === scope() && cache.original === resident()) return cache.files
    if (cache) refreshed.delete(store)
    return resident()
  })
  const [loading, setLoading] = createSignal(false)
  const [failure, fail] = createSignal<string>()
  const controller = createMemo(() => {
    scope()
    resident()
    const request = new AbortController()
    onCleanup(() => request.abort())
    return request
  })
  createEffect(on(controller, () => { setLoading(false); fail(undefined) }))
  const refresh = async () => {
    const sessionID = session()
    const current = detail.remote.scope()
    if (!sessionID || !current || !detail.current() || loading()) return
    setLoading(true)
    fail(undefined)
    const signal = controller().signal
    const owns = detail.ticket()
    const seen = new Set<string>()
    const data: DiffFileEntry[] = []
    let cursor: string | undefined
    do {
      const result = await store.link.request(current, "session.capturedChanges.list", { sessionID, signal, input: cursor ? { cursor } : undefined })
      if (!owns() || signal.aborted) return
      const page = result.status === "ok" ? readCapturedChangesPage(result.value) : undefined
      if (!page || page.cursor?.next && seen.has(page.cursor.next)) {
        setLoading(false)
        fail(result.status === "ok" ? "Captured changes could not be read." : describeOutcome(result, "Captured changes"))
        return
      }
      data.push(...page.data)
      cursor = page.cursor?.next
      if (cursor) seen.add(cursor)
    } while (cursor)
    refreshed.set(store, { scope: scope(), original: resident(), files: data })
    setVersion(n => n + 1)
    setLoading(false)
  }
  const marks = createMemo(() => {
    const rows = files() ?? []
    const versions = new Map<string, string>()
    for (const file of rows) versions.set(file.path, `${versions.get(file.path) ?? ""}${computePatchHash(file)}.`)
    return reconcileReviewMarks(session() ?? "", view()?.sourceEpoch ?? "", rows.map(file => ({
      path: file.path, placementMessageID: file.placementMessageID, additions: file.additions, deletions: file.deletions, patchHash: versions.get(file.path)!,
    })), changes().reviewMarks[0]())
  })
  const mark = (file: DiffFileEntry, action: FileReviewAction) => {
    const entry = marks()[(files() ?? []).indexOf(file)]
    if (!entry || !detail.current() || loading() || failure()) return
    changes().reviewMarks[1](previous => {
      const next = new Map(previous)
      if (action === "cleared") next.delete(entry.key)
      else next.set(entry.key, { status: action, updatedAt: Date.now() })
      return next
    })
  }
  return { detail, store, phone, view, session, scope, files, units, marks, mark, failure, loading, refresh }
}

type ChangesData = ReturnType<typeof useChanges>

function FileList(props: { data: ChangesData; files: readonly DiffFileEntry[]; open?: (file: DiffFileEntry) => void }) {
  const data = props.data
  const byID = createMemo(() => new Map(data.units().flatMap(unit => unit.messageIDs.map(id => [id, unit] as const))))
  const markByFile = createMemo(() => new Map(data.files()?.map((file, index) => [file, data.marks()[index]] as const)))
  return <PageList items={props.files}>{file => {
    const mark = () => markByFile().get(file)
    const label = () => mark()?.status === "reviewed" ? "Reviewed" : mark()?.status === "needs_work" ? "Needs work" : mark()?.stale ? "Changed since review" : undefined
    return <div data-file={file.path} data-message-id={file.placementMessageID}>
      <PhoneRow title={filePathParts(file.path).basename} value={delta(file)} icon="code" tone="tool" label={file.path}
        detail={[label(), byID().get(file.placementMessageID)?.prompt || file.path].filter(Boolean).join(" · ")}
        onClick={() => props.open ? props.open(file) : data.phone.go("diff", identity(data.session()!, file))}/>
    </div>
  }}</PageList>
}

function Retry(props: { data: ChangesData }) {
  const data = props.data
  return <>
    <Show when={!data.detail.current()}><PhoneNotice>Reconnect to verify the current revision. Only the last recorded changes are shown.</PhoneNotice></Show>
    <Show when={data.failure()}>{reason => <PhoneNotice error>{reason()} {data.files() ? "Showing the last confirmed revision." : ""}</PhoneNotice>}</Show>
    <PhoneRow title={data.loading() ? "Reading changes…" : data.failure() || data.files() === undefined ? "Retry changes" : "Refresh"} icon="refresh" disabled={data.loading() || !data.detail.current()} onClick={() => void data.refresh()}/>
  </>
}

function Captures(props: { data: ChangesData }) {
  const data = props.data
  const [filter, setFilter] = createSignal("")
  const choices = createMemo(() => {
    const placements = new Set(data.files()?.map(file => file.placementMessageID))
    return [{ id: "", label: "Entire Session" }, ...data.units().flatMap(unit => unit.messageIDs.some(id => placements.has(id)) ? [{ id: unit.id, label: unit.prompt?.slice(0, 96) || dateLabel(unit.started) }] : []).reverse()]
  })
  const turn = () => data.units().find(item => item.id === filter())
  const visible = createMemo(() => (data.files() ?? []).filter(file => !filter() || turn()?.messageIDs.includes(file.placementMessageID)))
  const totals = createMemo(() => summarizeFileChanges(visible()))
  const subject = () => ({ sessionID: data.session() })
  return <>
    <Show when={visible().length} fallback={<PhoneNotice>{data.files() === undefined ? "Captured changes have not been reported." : filter() && !turn() ? "Selected turn is outside the loaded history." : "No captured file changes."}</PhoneNotice>}>
      <p class="pd-prose">{totals().files} {totals().files === 1 ? "file" : "files"} · {visible().some(file => file.files.some(part => part.unavailable)) ? "Some patches unavailable" : `+${totals().additions} −${totals().deletions}`}</p>
      <FileList data={data} files={visible()}/>
    </Show>
    <Show when={choices().length > 1 || filter()}><Pick title="Scope" value={filter()} options={choices()} onChange={setFilter}/></Show>
    <PhoneRow title="Compare revisions" icon="diff" tone="tool" onClick={() => data.phone.go("diff", subject())}/>
    <PhoneRow title={data.view()?.revert ? "Redo" : "Undo changes"} icon={data.view()?.revert ? "redo" : "undo"} onClick={() => data.phone.go("undo", subject())}/>
    <PhoneRow title="Files & artifacts" icon="folder" onClick={() => data.phone.go("files", subject())}/>
    <Show when={visible().length}><PhoneRow title="Copy diff" icon="copy" disabled={!collectCopyableDiff(visible())} onClick={() => void data.detail.copy(collectCopyableDiff(visible()))}/></Show>
    <Retry data={data}/>
    <PhoneRow title="Open conversation" icon="chat" onClick={() => data.phone.openSession(data.session()!)}/>
  </>
}

export function DiffCode(props: { line: DiffLine; language: string }) {
  const tokens = createMemo(() => highlightCode(props.line.text, props.line.text.length < 4096 ? props.language : undefined))
  return <span class="pd-line" data-kind={props.line.kind}><span>{props.line.kind === "removed" ? "−" : props.line.kind === "added" ? "+" : " "}</span><code><For each={tokens()}>{token => <span class={token.kind && `code-token code-token--${token.kind}`}>{token.text}</span>}</For></code></span>
}

function SelectedFile(props: { data: ChangesData; file: DiffFileEntry; captured: boolean; change?: ToolChange }) {
  const data = props.data
  const phone = data.phone
  const file = () => props.file
  const group = () => props.change?.group ?? file()
  const owner = () => props.change?.target.messageID ?? file().placementMessageID
  const record = createMemo(() => props.captured ? data.marks()[data.files()?.indexOf(file()) ?? -1] : undefined)
  const lines = createMemo(() => {
    const rows = file().files.flatMap(patch => patch.unavailable ? [] : parseUnifiedPatch(patch.diff)?.unified ?? [])
    return rows.filter(row => row.kind === "added" || row.kind === "removed").slice(0, 5)
  })
  const source = createMemo(() => {
    if (!props.captured) return undefined
    if (props.change) return props.change.event
    const matches = phone.reader.evidence.events().filter(entry => entry.node.kind === "artifact" && entry.node.messageID === file().placementMessageID && entry.files.length === file().files.length && entry.files.every((patch, index) => patch.path === file().path && patch.diff === file().files[index]?.diff))
    return matches.length === 1 ? matches[0] : undefined
  })
  const [selection, select] = createSignal<Line>()
  const [showAll, setShowAll] = createSignal(false)
  const reference = createMemo(() => {
    const item = source()
    if (!item) return undefined
    const mark = selection()
    const patch = file().files[0]
    const linked = item.files.filter(part => part.path === file().path && !part.unavailable)
    const direct = props.change && mark && (linked.length !== 1 || linked[0]?.diff !== patch?.diff)
    if (direct && (!patch || resultComponent(item)?.text !== patch.diff)) return undefined
    const entry = mark ? { ...item, pick: { line: mark, file: direct ? undefined : file().path } } : item
    return evidenceReference(entry) ? entry : undefined
  })
  const attach = () => {
    const item = reference()
    if (!item || !data.detail.current()) return
    if (!phone.reader.evidence.attach([item])) return phone.notify(phone.reader.evidence.notice() ?? "The file or revision changed. Select it again.", true)
    phone.openSession(item.session)
    phone.notify("File reference attached to your draft.")
  }
  const mark = () => record()?.status
  const allowMark = () => data.detail.current() && !data.failure() && !data.loading() && !!record()
  const title = () => filePathParts(file().path).basename
  return <>
    <section class="pd-code pd-diff" aria-label={file().path}>
      <strong>{title()}</strong>
      <pre classList={{ "pd-code--wrap": wrapDiff.value() }} tabindex="0"><For each={lines()} fallback={file().files.some(part => part.unavailable) ? "Diff unavailable" : "No line comparison available"}>{line => <DiffCode language={title().split(".").at(-1) ?? ""} line={line}/>}</For></pre>
    </section>
    <Show when={props.captured && file() !== group()}>
      <PhoneRow title="Review full file" detail="This preview shows only the selected tool call." icon="diff" onClick={() => phone.go("diff", identity(data.session()!, group()))}/>
    </Show>
    <Show when={record()}>
      <PhoneButton disabled={!allowMark() || mark() === "reviewed"} onClick={() => data.mark(file(), "reviewed")}>{mark() === "reviewed" ? "Marked as reviewed" : "Mark reviewed"}</PhoneButton>
      <Show when={record()?.stale}><PhoneNotice>This file changed after your review. Check the current revision.</PhoneNotice></Show>
    </Show>
    <p class="pd-prose">{file().path} · {delta(file())}</p>
    <Show when={record()}>
      <p class="pd-detail">Marks stay in this tab for this Session and revision.</p>
      <PhoneRow title="Needs work" icon="alert" value={mark() === "needs_work" ? "Marked" : undefined} disabled={!allowMark() || mark() === "needs_work"} onClick={() => data.mark(file(), "needs_work")}/>
      <Show when={mark()}><PhoneRow title="Clear review" icon="undo" disabled={!allowMark()} onClick={() => data.mark(file(), "cleared")}/></Show>
    </Show>
    <PhoneRow title="Full diff" icon="diff" value={showAll() ? "Hide" : "Before and after"} onClick={() => { select(undefined); setShowAll(value => !value) }}/>
    <Show when={showAll()}><div class="pd-embed">
      <For each={file().files}>{patch => <Show when={!patch.unavailable} fallback={<PhoneNotice>This patch was not recorded.</PhoneNotice>}>
        <EvidenceSource kind="diff" text={patch.diff} path={patch.path} onLine={file().files.length === 1 ? select : undefined}/>
      </Show>}</For>
    </div></Show>
    <Show when={selection()}>{line => <PhoneRow title="Copy selected line" value={`${line().side ?? "Line"} ${line().number}`} icon="copy" onClick={() => void data.detail.copy(line().text)}/>}</Show>
    <PhoneRow title="Copy diff" icon="copy" disabled={!collectCopyableDiff([file()])} onClick={() => void data.detail.copy(collectCopyableDiff([file()]))}/>
    <Show when={props.captured}>
      <PhoneRow title={selection() ? "Attach selected line" : props.change ? "Attach tool result" : "Attach captured file"} icon="paperclip" disabled={!reference() || !data.detail.current()} onClick={attach}/>
      <PhoneRow title="Return to source" icon="chat" onClick={() => phone.openSession(data.session()!, owner(), props.change?.target.callID)}/>
      <PhoneRow title="Undo changes" icon="undo" onClick={() => phone.go("undo", identity(data.session()!, group()))}/>
    </Show>
    <PhoneRow title="Open file" icon="file" disabled={file().status === "deleted"} onClick={() => phone.go("files", { sessionID: data.session(), file: file().path, messageID: props.captured ? owner() : undefined, callID: props.change?.target.callID })}/>
    <SwitchRow title="Wrap diff lines" value={wrapDiff.value()} onChange={choice => { if (!wrapDiff.save(choice)) phone.notify("Cannot save wrapping in this browser.", true) }}/>
  </>
}

function Compare(props: { data: ChangesData }) {
  const data = props.data
  const phone = data.phone
  const [revision, setRevision] = createSignal<RevisionKind>("captured")
  const [target, setTarget] = createSignal(phone.target)
  const [source, setSource] = createSignal<readonly DiffFileEntry[]>()
  const [status, setStatus] = createSignal("")
  const [refresh, request] = createSignal(0)
  const [busy, setBusy] = createSignal(false)
  const captured = () => revision() === "captured"
  createEffect(on([data.scope, data.detail.current, revision, refresh], async () => {
    const kind = revision()
    const scope = data.detail.remote.scope()
    const sessionID = data.session()
    setSource(undefined)
    setBusy(false)
    setStatus("")
    if (kind === "captured") return
    if (!scope || !sessionID || !data.detail.current()) return setStatus("Reconnect to the device to compare revisions.")
    const controller = new AbortController()
    onCleanup(() => controller.abort())
    const signal = controller.signal
    const owns = data.detail.ticket()
    const fail = (reason: string) => { setStatus(reason); setBusy(false) }
    setBusy(true)
    const branch = kind === "branch" ? await data.store.link.request(scope, "vcs.branch", { sessionID, signal }) : undefined
    if (signal.aborted || !owns()) return
    if (branch && branch.status !== "ok") return fail(describeOutcome(branch, "Branch diff"))
    const heads = branch ? readBranchHeads(branch.value) : undefined
    if (branch && !heads?.default) return fail("This folder has no default branch to compare with.")
    const result = await data.store.link.request(scope, "vcs.diff", { sessionID, input: { mode: kind, context: 3 }, timeoutMs: 30_000, signal })
    if (signal.aborted || !owns()) return
    if (result.status !== "ok") return fail(describeOutcome(result, "Compare revisions"))
    const files = readRevisionDiff(result.value, kind)
    if (!files) return fail("The diff could not be read. Refresh to retry.")
    setStatus(heads ? `${heads.current ?? "Detached HEAD"} against ${heads.default}` : "Uncommitted changes")
    setSource(files)
    setBusy(false)
  }))
  const rows = () => captured() ? data.files() : source()
  const scoped = () => captured() && (target().callID !== undefined || target().itemID?.startsWith("tool:"))
  const change = createMemo(() => {
    if (!scoped()) return undefined
    const pick = target()
    const view = data.view()
    if (!view || !pick.callID || !pick.messageID || !pick.itemID || pick.sessionID !== view.id) return undefined
    const event = evidenceAt(phone.reader.evidence.events(), pick.itemID, pick.messageID)
    if (!event || event.tool?.callID !== pick.callID) return undefined
    const matches = toolChanges(event, view, data.files(), data.detail.state().history?.gap?.after)
      .filter(row => row.target.file === pick.file && row.target.revision === pick.revision)
    return matches.length === 1 ? matches[0] : undefined
  })
  const file = createMemo(() => {
    if (scoped()) return change()?.file
    const pick = target()
    if (!pick.file || !pick.messageID || pick.sessionID !== data.session()) return undefined
    const matches = rows()?.filter(item => item.path === pick.file && item.placementMessageID === pick.messageID && computePatchHash(item) === pick.revision)
    return matches?.length === 1 ? matches[0] : undefined
  })
  const select = (entry: DiffFileEntry) => {
    const next = identity(data.session()!, entry)
    if (captured()) phone.go("diff", next)
    else setTarget(next)
  }
  return <>
    <Show when={file() && target().revision} keyed fallback={<Show when={target().file && (scoped() || rows())}><PhoneNotice error>This revision changed or is no longer available. Choose the file again.</PhoneNotice></Show>}>
      {_revision => <SelectedFile data={data} file={file()!} captured={captured()} change={change()}/>}
    </Show>
    <Pick title="Revision" value={revision()} options={revisions} onChange={(value: RevisionKind) => { setTarget(value === "captured" ? phone.target : {}); setRevision(value) }}/>
    <Show when={!captured()}><PhoneNotice error={!busy() && !source()}>{busy() ? "Reading changes…" : status()}</PhoneNotice></Show>
    <Show when={!scoped()}>
      <Show when={rows()?.length === 0}><PhoneNotice>No changes in this revision.</PhoneNotice></Show>
      <FileList data={data} files={rows() ?? []} open={select}/>
    </Show>
    <Show when={captured()} fallback={<PhoneRow title="Refresh" icon="refresh" disabled={busy() || !data.detail.current()} onClick={() => request(i => i + 1)}/>}><Retry data={data}/></Show>
    <PhoneRow title="Captured changes" icon="file" onClick={() => phone.go("changes", { sessionID: data.session() })}/>
  </>
}

type Prompt = Extract<RemoteMessageView, { kind: "user" }>
const recorded = (row: RemoteMessageView): row is Prompt => row.kind === "user" && row.state !== "pending" && validSessionForkMessageID(row.id)
const promptTitle = (row: Prompt) => userMessageDisplay(row).text.trim() || row.attachments?.[0]?.name || row.id

export function undoPromptID(view: SessionView, messageID: string, gap?: string) {
  const start = view.messages.findIndex(row => row.id === messageID)
  const boundary = view.revert?.messageID
  if (boundary && start >= view.messages.findIndex(row => row.id === boundary)) return undefined
  for (let index = start; index >= 0; index--) {
    const row = view.messages[index]!
    if (index < start && row.id === gap || row.kind === "oversized" || dotSteerDisplay(row)) return undefined
    if (row.kind === "user" && (index === start || row.state !== "pending")) return recorded(row) ? row.id : undefined
  }
  return undefined
}

type RestoreRange = { paths: Set<string>; unavailable?: string }
const shortened = (row: RemoteMessageView) => row.kind === "oversized" || row.kind === "assistant" && row.shortened && !row.snapshotFiles

function includeSteps(range: RestoreRange, rows: readonly RemoteMessageView[]) {
  for (const row of rows) {
    if (row.kind !== "assistant") continue
    if (row.snapshotFiles) {
      for (const path of row.snapshotFiles) range.paths.add(path)
      continue
    }
    if (row.parts.some(part => part.kind === "tool" && ["edit", "write", "patch", "apply_patch", "shell"].includes(part.name)))
      range.unavailable ??= row.snapshotUnavailable || "The machine did not save a file snapshot for this step."
  }
}

const readRanges = new WeakMap<RemoteStore, { key: string; range: RestoreRange }>()

async function readLaterSteps(data: ChangesData, view: SessionView, messageID: string, signal: AbortSignal) {
  const scope = data.detail.remote.scope()
  if (!scope || !data.store.link.hasMatchingContract?.(scope)) return "Reconnect to a current machine to check later messages."
  const range: RestoreRange = { paths: new Set() }
  const seen = new Set<string>()
  let after: string | undefined = messageID
  while (after) {
    if (seen.has(after)) return "The machine returned the same history page twice."
    seen.add(after)
    const answer = await data.store.link.request(scope, "session.snapshot", {
      sessionID: view.id, signal, hydrateLive: false, input: { after, limit: 100, maxBytes: 4 * 1024 * 1024 },
    })
    if (signal.aborted) return undefined
    if (answer.status !== "ok") return describeOutcome(answer, "Later messages")
    const page = readSnapshot(answer.value && typeof answer.value === "object" ? Reflect.get(answer.value, "data") : undefined)
    if (!page || page.sessionID !== view.id || page.watermarkSessionID !== view.id || page.sourceEpoch !== view.sourceEpoch ||
      page.watermark !== view.watermark || page.revert?.messageID !== view.revert?.messageID || page.headUnchanged)
      return "The conversation changed while checking later messages. Review it again."
    if (page.messages.some(shortened)) return "A later message is too large to verify its file changes. Choose a more recent prompt."
    includeSteps(range, page.messages)
    after = page.after
  }
  return range
}

type RestoreIntent = { subject: string; redo: boolean; messageID: string; state: "pending" | "unknown" | "reported"; text: string }
const restores = new WeakMap<RemoteStore, Signal<ReadonlyMap<string, RestoreIntent>>>()

function Restore(props: { data: ChangesData }) {
  const data = props.data
  const phone = data.phone
  const store = data.store
  const subject = createMemo(() => JSON.stringify([data.detail.state().owner?.id, data.detail.state().activeDeviceID, data.session()]))
  const [read, save] = restores.get(store) ?? createSignal<ReadonlyMap<string, RestoreIntent>>(new Map())
  restores.set(store, [read, save])
  const pending = () => read().get(subject())
  const record = (intent: RestoreIntent) => save(current => new Map(current).set(intent.subject, intent))
  const remove = (key: string) => save(current => { const next = new Map(current); next.delete(key); return next })
  const [result, report] = createSignal<string>()
  const [failure, fail] = createSignal<string>()
  const [checking, setChecking] = createSignal(false)
  const history = () => data.detail.state().history
  const messages = createMemo(() => data.view()?.messages ?? [])
  const staged = createMemo(() => data.view()?.revert)
  const older = () => {
    if (history()?.before && messages().length) store.readAt(messages()[0]!.id)
    void store.loadOlderMessages()
  }
  const redo = () => !!staged() && (phone.id === "restore" ? phone.target.itemID === "redo" : !phone.target.messageID)
  const boundary = createMemo(() => staged() ? messages().findIndex(row => row.id === staged()?.messageID) : messages().length)
  const turns = createMemo(() => messages().slice(0, Math.max(0, boundary())).filter(recorded).toReversed())
  const selected = createMemo(() => {
    const view = data.view()
    const target = phone.target
    if (!view) return undefined
    if (redo()) return messages().filter(recorded).find(row => row.id === staged()?.messageID)
    if (target.sessionID !== view.id || !target.messageID) return undefined
    if (target.file) {
      const file = data.files()?.find(item => item.path === target.file && item.placementMessageID === target.messageID && computePatchHash(item) === target.revision)
      if (!file) return undefined
      const prompt = undoPromptID(view, file.placementMessageID, history()?.gap?.after)
      return turns().find(row => row.id === prompt)
    }
    if (phone.id === "undo" && target.revision && target.revision !== view.sourceEpoch) return undefined
    return turns().find(row => row.id === target.messageID)
  })
  const later = createMemo(() => {
    const prompt = selected()
    return prompt && !redo() ? messages().slice(messages().indexOf(prompt) + 1) : []
  })
  const missing = createMemo(() => {
    const prompt = selected()
    const view = data.view()
    if (!prompt || !view || redo()) return undefined
    const gap = history()?.gap
    const edge = gap ? messages().findIndex(row => row.id === gap.after) : -1
    if ((!gap || edge >= 0 && messages().indexOf(prompt) > edge) && !later().some(shortened)) return undefined
    return JSON.stringify([data.scope(), store.selectionFence(), view.watermark, prompt.id, staged()?.messageID])
  })
  const [retry, retryRead] = createSignal(0)
  const [checked, setChecked] = createSignal<{ key: string; range?: RestoreRange; error?: string }>()
  const ready = createMemo(() => data.detail.current() && !data.view()?.incomplete && data.view()?.status !== "running" && history()?.status !== "stale" && history()?.status !== "loading")
  createEffect(on([missing, ready, retry], async ([key, enabled]) => {
    if (!key || !enabled) return
    const cached = readRanges.get(store)
    if (cached?.key === key) {
      setChecked(cached)
      return
    }
    if (phone.id !== "undo" || pending() || result()) return
    const request = new AbortController()
    onCleanup(() => request.abort())
    const owns = data.detail.ticket()
    setChecked(undefined)
    const range = await readLaterSteps(data, data.view()!, selected()!.id, request.signal).catch(() => "Could not check the later messages.")
    if (!owns() || request.signal.aborted || key !== missing() || !range) return
    if (typeof range === "string") {
      setChecked({ key, error: range })
      return
    }
    readRanges.set(store, { key, range })
    setChecked({ key, range })
  }))
  const range = createMemo(() => {
    if (missing()) return checked()?.key === missing() ? checked()?.range : undefined
    const current: RestoreRange = { paths: new Set() }
    includeSteps(current, later())
    return current
  })
  const paths = createMemo(() => [...new Set([...(range()?.paths ?? []), ...(staged()?.files ?? [])])])
  const resolved = (path: string) => resolveFileReference({ raw: path, path }, data.detail.session()?.directory).resolvedPath
  const files = createMemo(() => {
    const ids = new Set(later().map(row => row.id))
    const affected = new Set(paths().map(resolved))
    return (data.files() ?? []).filter(file => ids.has(file.placementMessageID) && affected.has(resolved(file.path)))
  })
  const otherPaths = createMemo(() => {
    const captured = new Set(files().map(file => resolved(file.path)))
    return paths().filter(path => !captured.has(resolved(path)))
  })
  const action = () => redo() ? paths().length ? "Redo changes" : "Redo conversation" : paths().length ? "Restore files" : "Undo conversation"
  const description = () => redo()
    ? "Bring back this prompt and every message after it. " + (paths().length ? "Reapply the saved changes to the listed files." : "No files will change.")
    : "Undo this prompt and every message after it. " + (paths().length ? "Restore the listed files to their earlier versions. Newer edits stay in place." : "No files will change.") + " Sending a new prompt makes this undo permanent."
  const target = createMemo(() => {
    const view = data.view()
    const messageID = redo() ? staged()?.messageID : selected()?.id
    if (!view || !messageID || !validSessionForkMessageID(messageID) || !range()) return undefined
    const itemID = redo() ? "redo" : "undo"
    const revision = JSON.stringify([data.scope(), store.selectionFence(), view.watermark, data.detail.session()?.title, messageID,
      selected()?.created, selected()?.editRevision, itemID, staged(), paths(), revisionsFor(files())])
    return { sessionID: view.id, messageID, revision, itemID }
  })
  const matches = () => {
    const value = target()
    const expected = phone.target
    return !!value && value.revision === expected.revision && value.sessionID === expected.sessionID && value.messageID === expected.messageID && value.itemID === expected.itemID
  }
  const reason = createMemo(() => {
    if (!data.detail.current() || data.view()?.incomplete || history()?.status === "stale") return "Reconnect to verify this conversation."
    if (isManagedSubagent(data.detail.session())) return "Subagent Sessions are read-only. Open the parent Session."
    if (data.view()?.status === "running") return "Wait for this Session to finish before undoing or redoing a prompt."
    if (history()?.status === "loading") return "Checking the conversation…"
    if (phone.id === "restore" && !matches()) return "Choose the prompt again to review the current conversation."
    if (!selected() && !redo()) return phone.target.messageID ? "The selected turn is no longer available. Choose a recorded prompt." : undefined
    if (!range()) return checked()?.error ?? "Checking later messages…"
    if (phone.target.file && !files().some(file => file.path === phone.target.file && file.placementMessageID === phone.target.messageID)) return "This file is not in the recorded snapshots for that turn. Review the conversation instead."
    if (!paths().length && range()?.unavailable) return `Undo is not available for this turn: ${range()?.unavailable}`
    return undefined
  })
  const check = async () => {
    const intent = pending()
    const scope = data.detail.remote.scope()
    const sessionID = data.session()
    if (!intent || intent.state === "pending" || checking() || !scope || !sessionID || !data.detail.current()) return
    const owns = data.detail.ticket()
    setChecking(true)
    const answer = await store.link.request(scope, "session.get", { sessionID, timeoutMs: 10_000 }).catch(() => undefined)
    setChecking(false)
    if (!owns() || intent !== pending()) return
    if (!answer) {
      fail("Could not check the restore point. Reconnect and check again.")
      return
    }
    const value = answer.status === "ok" && answer.value && typeof answer.value === "object" ? Reflect.get(answer.value, "data") : undefined
    if (!value || typeof value !== "object" || Reflect.get(value, "id") !== sessionID) {
      fail(answer.status === "ok" ? "Could not verify this Session." : describeOutcome(answer, "Restore check"))
      return
    }
    const raw = Reflect.get(value, "revert")
    const current = readStagedRevert(raw)
    if (raw && !current) {
      fail("The machine did not report a readable restore point.")
      return
    }
    if (JSON.stringify(current) !== JSON.stringify(staged())) {
      await store.reloadMessages()
      if (!owns()) return
      if (JSON.stringify(current) !== JSON.stringify(staged())) {
        fail("The Session changed during the check. Review its latest changes.")
        return
      }
    }
    remove(intent.subject)
    fail(undefined)
    report(current ? `Currently undone from ${current.messageID}. ${revertReport("undone", current.files, current.skipped ?? [])}` : "No undo is currently staged.")
  }
  const submit = async () => {
    const scope = data.detail.remote.scope()
    const value = target()
    if (phone.id !== "restore" || !value || !scope || pending() || result() || failure() || reason() || !matches()) return
    const owns = data.detail.ticket()
    const redo = value.itemID === "redo"
    const intent: RestoreIntent = { subject: subject(), messageID: value.messageID, redo, state: "pending", text: "Waiting for the machine…" }
    const input = redo ? { staged: value.messageID } : { messageID: value.messageID, staged: staged()?.messageID ?? "", files: true }
    record(intent)
    fail(undefined)
    const answer = await store.link.request(scope, redo ? "session.revert.clear" : "session.revert.stage", {
      sessionID: value.sessionID, input, timeoutMs: 60_000,
    }).catch(() => undefined)
    if (answer?.status === "failed" && answer.error.code !== "outcome_unknown" || answer?.status === "unavailable" && answer.reason !== "connection-changed" && answer.reason !== "cancelled") {
      if (owns()) fail(describeOutcome(answer, redo ? "Redo" : "Undo"))
      remove(intent.subject)
      return
    }
    const decoded = answer?.status === "ok" && answer.value && typeof answer.value === "object" ? readStagedRevert(Reflect.get(answer.value, redo ? "report" : "data")) : undefined
    if (!decoded || decoded.messageID !== intent.messageID) {
      record({ ...intent, state: "unknown", text: "The outcome is unknown. Check the machine before trying another restore." })
      return
    }
    const text = revertReport(redo ? "redone" : "undone", decoded.files, decoded.skipped ?? [])
    record({ ...intent, state: "reported", text })
    if (owns()) report(text)
  }
  createEffect(() => {
    const intent = pending()
    if (intent?.state !== "reported" || !data.detail.current() || (intent.redo ? !!staged() : intent.messageID !== staged()?.messageID)) return
    report(intent.text)
    remove(intent.subject)
  })
  return <>
    <Show when={pending()} fallback={<Show when={result()}>{text => <PhoneNotice>{text()}</PhoneNotice>}</Show>}>{intent => <>
      <PhoneNotice error={intent().state === "unknown"}>{intent().text}</PhoneNotice>
      <Show when={intent().state !== "pending"}><PhoneButton busy={checking()} disabled={!data.detail.current()} onClick={() => void check()}>Check restore</PhoneButton></Show>
    </>}</Show>
    <Show when={failure()}>{message => <PhoneNotice error>{message()}</PhoneNotice>}</Show>
    <Show when={phone.id === "restore" && matches() && !reason() && !pending() && !result() && !failure()} fallback={<>
      <Show when={!pending() && !result() && !failure() && reason()}>{text => <PhoneNotice>{text()}</PhoneNotice>}</Show>
      <Show when={phone.id === "undo" && !pending() && !result()} fallback={<PhoneRow title="Review changes" icon="diff" onClick={() => phone.go("changes", { sessionID: data.session() })}/> }>
        <Show when={selected()}>{row => <p class="pd-prose">“{promptTitle(row())}”</p>}</Show>
        <Show when={redo() && staged()}>{item => <p class="pd-prose">{revertReport("undone", item().files, item().skipped ?? [])}</p>}</Show>
        <Show when={target()}>{item => <>
          <Show when={!reason()}><p class="pd-prose">{description()}</p></Show>
          <Show when={files().length}><FileList data={data} files={files()}/></Show>
          <PageList items={otherPaths()}>{path => <PhoneRow title={path} icon="file" tone="tool"/>}</PageList>
          <PhoneRow title={redo() ? "Review redo" : "Review restore"} icon={redo() ? "redo" : "undo"}
            value={paths().length ? `${paths().length} ${paths().length === 1 ? "file" : "files"}` : "Conversation"} disabled={!!reason()} onClick={() => phone.go("restore", item())}/>
        </>}</Show>
        <Show when={missing() && checked()?.error}><PhoneRow title="Retry later messages" icon="refresh" disabled={!ready()} onClick={() => retryRead(version => version + 1)}/></Show>
        <Show when={!staged() || turns().length}>
          <PhoneSection title={staged() ? "Undo an earlier prompt" : "Choose a prompt"}/>
          <PageList items={turns()} fallback={<PhoneNotice>No recorded prompts in the loaded history.</PhoneNotice>}>{item => <div data-message-id={item.id}>
            <PhoneRow title={promptTitle(item)} detail={dateLabel(item.created)} value={item.id === selected()?.id ? "Selected" : undefined} icon="chat"
              onClick={() => phone.go("undo", { sessionID: data.session(), messageID: item.id, revision: data.view()?.sourceEpoch })}/>
          </div>}</PageList>
        </Show>
        <Show when={history()?.error}>{error => <PhoneNotice error>{error()}</PhoneNotice>}</Show>
        <Show when={boundary() < 0 && staged()}>{item => <PhoneRow title="Find undone prompt" icon="history" disabled={!ready()} onClick={() => void store.openHistoryAt(item().messageID).then(found => { if (!found) fail("The undone prompt could not be loaded.") })}/>}</Show>
        <Show when={history()?.before || history()?.status === "error"}><PhoneRow title={history()?.status === "error" ? "Retry earlier messages" : "Load earlier messages"} icon="history" disabled={!ready()} onClick={older}/></Show>
        <Show when={phone.target.file}><Retry data={data}/></Show>
      </Show>
    </>}>
      <Confirm title={`${action()} · ${data.detail.session()?.title}`} submit={action()} onConfirm={() => void submit()} onCancel={phone.back}>
        <Show when={selected()}>{row => <p>“{promptTitle(row())}”</p>}</Show>
        <p class="pd-detail">{target()?.messageID}</p>
        <p>{description()}</p>
        <PageList items={paths()}>{path => <p>{path}</p>}</PageList>
      </Confirm>
    </Show>
    <PhoneRow title="Open conversation" icon="chat" onClick={() => phone.openSession(data.session()!)}/>
  </>
}

export function Changes(props: PhoneProps) {
  const data = useChanges(props)
  return <Show when={data.session()} fallback={<NeedChat phone={props} reason="Open the chat that recorded the change to inspect its files."/>}>
    <Switch>
      <Match when={props.id === "changes"}><Captures data={data}/></Match>
      <Match when={props.id === "diff"}><Compare data={data}/></Match>
      <Match when={props.id === "undo" || props.id === "restore"}><Restore data={data}/></Match>
    </Switch>
  </Show>
}
