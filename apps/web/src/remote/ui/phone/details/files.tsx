import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, Show, Switch, untrack } from "solid-js"
import { formatArtifactSize, isManagedArtifactLink, previewable } from "../../../artifact"
import { readFileFind, type FileFindResult } from "../../../catalog"
import { describeOutcome } from "../../../outcome"
import type { MessageAttachment } from "../../../projection"
import { classifyDisplayKind, collectSessionArtifacts, createLocalUrlRegistry, displayKindLabel, LOCAL_TEXT_PREVIEW_LIMIT } from "../../artifact-dock-model"
import { ArtifactPreview, type PreviewTarget } from "../../artifact-preview"
import { AttachmentDownload } from "../../attachment-download"
import { EvidenceSource } from "../../evidence-source"
import { computePatchHash } from "../../focus-changes"
import { createSessionFiles } from "../../session-files"
import { matchesCapturedFile, resolveFileReference } from "../../transcript-links"
import { fileTypeName, isSafeWorkspacePath, normalizeWorkspacePath, parentFolderPath } from "../../workspace-files"
import type { PhoneProps, PhoneTarget } from "../contract"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection, PhoneVista } from "../controls"
import { fileContext } from "./display"
import { useDraftMention } from "./mention"
import { PageList } from "./paging"
import { NeedChat, saveFile, Search, useDetail } from "./shared"
import { selectedTeam } from "./team"

const imageMime = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"])
const image = (kind: string) => kind === "image" || kind === "gif"
const relative = (path: string, directory?: string) => {
  const full = path.replaceAll("\\", "/")
  const root = directory?.replaceAll("\\", "/").replace(/\/+$/, "")
  const name = root && full.startsWith(`${root}/`) ? full.slice(root.length + 1) : full
  return isSafeWorkspacePath(name) ? normalizeWorkspacePath(name) : undefined
}

function useFiles(phone: PhoneProps) {
  const detail = useDetail(phone)
  const files = createSessionFiles()
  const target = createMemo(() => {
    const current = files.target()
    return current && current.sessionID === detail.view()?.id ? current : undefined
  })
  const directory = () => target() ? files.directory() : undefined
  const origin = (more: PhoneTarget) => ({ ...more, sessionID: target()?.sessionID })
  const read = createMemo(() => ({ messages: detail.view()?.messages, changes: detail.view()?.capturedChanges, tasks: selectedTeam(detail)?.tasks }), undefined, {
    equals: (prior, next) => prior?.messages === next.messages && prior?.changes === next.changes && prior?.tasks === next.tasks,
  })
  const catalog = createMemo(() => {
    const source = read()
    const all = collectSessionArtifacts({ sessionID: target()?.sessionID, sessionDirectory: directory(), messages: source.messages ?? [], capturedChanges: source.changes, tasks: source.tasks })
    return [...all.session, ...all.childTasks]
  })
  const attachments = createMemo(() => (read().messages ?? []).flatMap(message => message.kind === "user" ? (message.attachments ?? []).map((file, index) => ({
    messageID: message.id, file, id: `${index}:${file.digest}`,
  })) : []))
  const entry = createMemo(() => {
    const value = phone.target
    if (!value.sessionID || value.sessionID !== target()?.sessionID || !value.file) return undefined
    const found = catalog().find(item => item.key === value.itemID && item.path === value.file && item.ownerSessionID === value.taskID)
    if (found) return found.reference
    const path = relative(value.file, directory())
    if (!path || value.itemID && value.itemID !== "workspace") return undefined
    const reference = resolveFileReference({ raw: path, path }, directory())
    return isManagedArtifactLink(reference, directory()) ? reference : undefined
  })
  const attachment = createMemo(() => {
    const value = phone.target
    if (value.sessionID !== target()?.sessionID || !value.messageID || !value.itemID) return undefined
    return attachments().find(item => item.messageID === value.messageID && item.id === value.itemID && item.file.digest === value.revision)
  })
  const preview = createMemo((): PreviewTarget | undefined => {
    const current = target()
    const reference = entry()
    if (!current || !reference || !detail.current()) return undefined
    return { ...current, reference, generation: detail.state().generation, opener: null, changed: false }
  }, undefined, { equals: (a, b) => a?.deviceID === b?.deviceID && a?.sessionID === b?.sessionID && a?.generation === b?.generation && a?.reference.resolvedPath === b?.reference.resolvedPath })
  return { detail, phone, files, target, directory, origin, catalog, attachments, attachment, preview }
}

type FileProps = { data: ReturnType<typeof useFiles> }

function Browse(props: FileProps) {
  const data = props.data
  const phone = data.phone
  const detail = data.detail
  const [input, setInput] = createSignal("")
  const [query, search] = createSignal("")
  const [retry, setRetry] = createSignal(0)
  const [listing, setListing] = createSignal<FileFindResult & { readonly truncated?: boolean }>()
  const folder = createMemo(() => phone.target.itemID === "folder" && phone.target.file ? relative(phone.target.file, data.directory()) : "")
  const results = createMemo(() => {
    const value = listing()
    if (!value || value.status !== "ok") return []
    return value.files.filter(item => isSafeWorkspacePath(item.path))
  })
  const issue = createMemo(() => {
    const value = listing()
    if (value && value.status !== "ok") return value.message
    if (folder() === undefined) return "This folder lies outside the selected Session."
    if (!detail.current()) return "Reconnect to browse files on this machine."
    if (!query() && !data.directory()) return "This Session has no workspace folder. Search by file name instead."
    return undefined
  })
  createEffect(on([detail.scope, data.directory, detail.current, data.target, folder, query, retry], () => {
    const current = data.target()
    const scope = detail.remote.scope()
    const path = folder()
    const term = query()
    setListing(undefined)
    if (!detail.current() || !scope || !current || path === undefined || !term && !data.directory()) return
    const request = new AbortController()
    const signal = request.signal
    const owns = detail.ticket()
    onCleanup(() => request.abort())
    const find = async (): Promise<FileFindResult & { readonly truncated?: boolean }> => {
      if (!term) return data.files.listDirectory(path, signal)
      const result = await detail.remote.store.link.request(scope, "fs.find", { sessionID: current.sessionID, input: { query: term, limit: 50 }, signal })
      if (result.status !== "ok") return { status: "failed", message: describeOutcome(result, "File search") }
      const items = readFileFind(result.value)
      return items ? { status: "ok", files: items, truncated: items.length === 50 } : { status: "failed", message: "The machine returned unreadable matches." }
    }
    void find().then(result => { if (!signal.aborted && owns()) setListing(result) }, () => {
      if (!signal.aborted && owns()) setListing({ status: "failed", message: "Could not read this folder. Check the connection and try again." })
    })
  }))
  const choose = (name: string, directory: boolean) => {
    if (!detail.current() || !isSafeWorkspacePath(name)) return
    const path = normalizeWorkspacePath(name)
    if (directory) return phone.go("files", data.origin({ itemID: "folder", file: path }))
    const kind = classifyDisplayKind(path)
    phone.go(previewable(path) ? image(kind) ? "image" : "artifact" : "files", data.origin({ file: path, itemID: "workspace" }))
  }
  const again = () => setRetry(n => n + 1)
  return <div aria-busy={!!detail.remote.scope() && !listing() && !issue()}>
    <p class="pd-prose">{query() ? `Matches for “${query()}”` : [data.directory(), folder()].filter(Boolean).join("/") || "Session files"}</p>
    <form class="pd-file-find" onSubmit={event => { event.preventDefault(); const term = input().trim(); if (query() === term) again(); else search(term) }}>
      <Search label="Search files" value={input()} onChange={value => { setInput(value); if (!value) search("") }}/>
      <PhoneButton type="submit" tone="secondary" disabled={!input().trim() || !detail.current()}>Search</PhoneButton>
    </form>
    <Show when={folder() && !query()}><PhoneRow title="Parent folder" icon="folder" onClick={() => phone.go("files", data.origin({ file: parentFolderPath(folder()!), itemID: "folder" }))}/></Show>
    <Show when={!issue()} fallback={<PhoneNotice error>{issue()}</PhoneNotice>}>
      <PageList items={results()} fallback={<PhoneNotice>{!listing() ? "Reading files…" : query() ? "No matching files." : "This folder is empty."}</PhoneNotice>}>{item => {
        const folder = item.kind === "directory"
        const name = item.path.split("/").at(-1) ?? item.path
        return <PhoneRow title={folder ? `${name}/` : name} detail={query() ? item.path : undefined} icon={folder ? "folder" : "file"} label={item.path} value={folder ? "Folder" : fileTypeName(name)} onClick={() => choose(item.path, folder)}/>
      }}</PageList>
      <Show when={listing()?.truncated}><PhoneNotice>{query() ? "Showing up to 50 matches. Refine the search to narrow the results." : "Some entries were omitted. Search by file name to find more."}</PhoneNotice></Show>
    </Show>
    <PhoneRow title="Task artifacts" value={String(data.catalog().length)} icon="layers" onClick={() => phone.go("artifacts", data.origin({}))}/>
    <PhoneRow title="Captured changes" icon="diff" tone="tool" onClick={() => phone.go("changes", data.origin({}))}/>
    <PhoneRow title="Refresh" icon="refresh" disabled={!detail.current() || !listing() && !issue()} onClick={again}/>
    <Show when={query()}><PhoneRow title="Clear search" icon="close" onClick={() => { search(""); setInput("") }}/></Show>
    <Show when={!detail.current()}><PhoneRow title="Connection status" icon="devices" onClick={() => phone.go("status")}/></Show>
  </div>
}

function Originals(props: FileProps & { path: string }) {
  const data = props.data
  const phone = data.phone
  const insert = useDraftMention(phone)
  const [pending, setPending] = createSignal(false)
  const scoped = () => {
    const target = phone.catalogTarget
    const name = relative(props.path, data.directory())
    const owner = data.target()
    if (!owner || !target || !("sessionID" in target) || target.sessionID !== owner.sessionID || !name || phone.target.taskID && phone.target.taskID !== owner.sessionID || !data.detail.current()) return undefined
    return { id: owner.sessionID, name }
  }
  const signal = createMemo(() => {
    data.detail.scope()
    const controller = new AbortController()
    onCleanup(() => controller.abort())
    return controller.signal
  })
  createEffect(on(signal, () => setPending(false)))
  const mention = async () => {
    const file = scoped()
    const device = data.detail.remote.scope()
    if (!file || pending() || !device) return
    if (!fileContext.value()) return phone.draft(file.name)
    setPending(true)
    const owns = data.detail.ticket()
    const controller = signal()
    const result = await data.detail.remote.queries.request(device, "fs.find", { sessionID: file.id, input: { query: file.name, limit: 50 }, signal: controller })
    if (controller.aborted) return
    setPending(false)
    if (!owns() || scoped()?.name !== file.name || scoped()?.id !== file.id || !fileContext.value()) return
    if (result.status !== "ok") return phone.notify(describeOutcome(result, "File context"), true)
    const entries = readFileFind(result.value)?.filter(item => item.kind === "file" && relative(item.path, data.directory()) === file.name)
    const selected = entries?.length === 1 ? entries[0] : undefined
    if (!selected) return phone.notify("The file could not be matched in this chat. Refresh the folder to check the path.", true)
    insert({ kind: "file", value: selected.path, label: selected.path, uri: selected.uri })
  }
  const reference = () => resolveFileReference({ raw: props.path, path: props.path }, data.directory())
  const changes = createMemo(() => data.detail.view()?.capturedChanges?.filter(change => matchesCapturedFile(reference(), change.path, data.directory())) ?? [])
  return <>
    <For each={changes()}>{change => <PhoneRow title="Captured revision" detail={change.placementMessageID} icon="diff" tone="tool" onClick={() => phone.go("diff", data.origin({ file: change.path, messageID: change.placementMessageID, revision: computePatchHash(change) }))}/>}</For>
    <Show when={phone.target.messageID}>{id => <PhoneRow title="Return to source" icon="chat" onClick={() => phone.openSession(data.target()!.sessionID, id(), phone.target.callID)}/>}</Show>
    <Show when={phone.target.taskID !== data.target()?.sessionID ? phone.target.taskID : undefined}>{id => <PhoneRow title="Owning task" detail={id()} icon="team" onClick={() => phone.openSession(id())}/>}</Show>
    <Show when={scoped()}><PhoneRow title={fileContext.value() ? "Mention file in draft" : "Insert path in draft"} icon="at" disabled={pending()} value={pending() ? "Checking…" : undefined} onClick={() => void mention()}/></Show>
    <PhoneRow title="Copy path" icon="copy" onClick={() => void data.detail.copy(props.path)}/>
    <PhoneRow title="All files" icon="folder" onClick={() => phone.go("files", data.origin({}))}/>
  </>
}

function TextFile(props: FileProps) {
  const data = props.data
  const phone = data.phone
  const path = () => phone.target.file && phone.target.sessionID === data.target()?.sessionID ? relative(phone.target.file, data.directory()) : undefined
  const [version, reload] = createSignal(0)
  const [bytes, setBytes] = createSignal<Uint8Array>()
  const [error, setError] = createSignal<string>()
  const text = createMemo(() => {
    const contents = bytes()
    if (!contents || contents.byteLength > LOCAL_TEXT_PREVIEW_LIMIT || contents.subarray(0, 4096).includes(0)) return undefined
    return new TextDecoder().decode(contents)
  })
  const target = createMemo(() => JSON.stringify([data.detail.scope(), path(), data.detail.current()]))
  createEffect(on([target, version], () => {
    const name = path()
    const owner = data.target()
    setBytes(undefined)
    setError(undefined)
    if (!name || !owner || !data.detail.current()) return
    const request = new AbortController()
    const owns = data.detail.ticket()
    void data.detail.remote.store.loadSessionFile({ ...owner, path: name }, request.signal).then(value => {
      if (owns() && !request.signal.aborted) setBytes(value)
    }, (reason: unknown) => {
      if (owns() && !request.signal.aborted) setError(reason instanceof Error ? reason.message : "Could not read the file.")
    })
    onCleanup(() => request.abort())
  }))
  return <Show when={path()} fallback={<><PhoneNotice error>This is not a file in the selected workspace.</PhoneNotice><PhoneRow title="Browse files" icon="folder" onClick={() => phone.go("files", data.origin({}))}/></>}>
    {name => <div aria-busy={data.detail.current() && !bytes() && !error()}>
      <p class="pd-prose">{name()}</p>
      <Show when={bytes()} fallback={<PhoneNotice error={!!error()}>{error() ?? (data.detail.current() ? "Reading file…" : "Reconnect to this machine to read the original.")}</PhoneNotice>}>{content => <>
        <p class="pd-detail">{fileTypeName(name())} · {formatArtifactSize(content().byteLength)}</p>
        <Show when={text() !== undefined} fallback={<PhoneNotice>{content().byteLength > LOCAL_TEXT_PREVIEW_LIMIT ? "File exceeds the 512 KiB inline preview limit." : "Binary file. Save a copy to open it locally."}</PhoneNotice>}>
          <div class="pd-embed"><EvidenceSource kind="code" path={name()} text={text()!}/></div>
          <PhoneRow title="Copy code" icon="copy" onClick={() => void data.detail.copy(text()!)}/>
        </Show>
        <PhoneRow title="Save a copy" icon="download" onClick={() => saveFile(new Blob([Uint8Array.from(content())], { type: "application/octet-stream" }), name().split("/").at(-1)!)}/>
        <Show when={previewable(name())}><PhoneRow title="Open preview" icon="file" onClick={() => phone.go(image(classifyDisplayKind(name())) ? "image" : "artifact", data.origin({ file: name(), itemID: "workspace", messageID: phone.target.messageID }))}/></Show>
      </>}</Show>
      <PhoneRow title="Refresh" icon="refresh" disabled={!data.detail.current() || !bytes() && !error()} onClick={() => reload(n => n + 1)}/>
      <Originals data={data} path={name()}/>
    </div>}
  </Show>
}

function Attachment(props: FileProps & { file: MessageAttachment }) {
  const data = props.data
  const [attempt, retry] = createSignal(0)
  const [source, setSource] = createSignal<string>()
  const [failed, setFailed] = createSignal(false)
  const [zoom, setZoom] = createSignal(false)
  const file = props.file
  createEffect(on([data.detail.scope, data.detail.current, attempt], () => {
    const target = data.target()
    setSource(undefined)
    setFailed(false)
    if (!target || !data.detail.current() || !imageMime.has(file.mime)) return
    const request = new AbortController()
    const owns = data.detail.ticket()
    const urls = createLocalUrlRegistry()
    onCleanup(() => { request.abort(); urls.revokeAll() })
    void data.detail.remote.store.loadAttachmentFile({ ...target, ...file }, request.signal).then(blob => {
      if (owns() && !request.signal.aborted) setSource(urls.create(blob))
    }, () => { if (owns() && !request.signal.aborted) setFailed(true) })
  }))
  return <div aria-busy={data.detail.current() && imageMime.has(file.mime) && !source() && !failed()}>
    <Show when={source() && !failed()} fallback={<>
      <PhoneNotice error={failed()}>{!data.detail.current() ? "Reconnect to read this image." : failed() ? "The image cannot be displayed." : "Loading image…"}</PhoneNotice>
      <Show when={failed()}><PhoneButton tone="secondary" onClick={() => retry(n => n + 1)}>Retry</PhoneButton></Show>
    </>}>
      <button type="button" class="pd-image" aria-label="Zoom image" aria-pressed={zoom()} onClick={() => setZoom(value => !value)}><img src={source()} alt={file.name} onError={() => setFailed(true)}/></button>
      <PhoneRow title="Fit image" value={zoom() ? "Actual size" : "Fit"} icon="maximize" onClick={() => setZoom(value => !value)}/>
      <a class="phone-button" href={source()} download={file.name}>Save a copy</a>
    </Show>
    <p class="pd-prose">{file.name} · {formatArtifactSize(file.bytes)}</p>
    <PhoneRow title="Return to source" icon="chat" onClick={() => data.phone.openSession(data.target()!.sessionID, data.phone.target.messageID)}/>
  </div>
}

function Artifacts(props: FileProps) {
  const data = props.data
  const phone = data.phone
  const images = () => phone.id === "image"
  const [query, search] = createSignal("")
  const matches = (label: string) => label.toLowerCase().includes(query().trim().toLowerCase())
  const items = createMemo(() => data.catalog().filter(item => (!images() || image(item.kind)) && matches(`${item.label} ${item.path} ${item.ownerLabel ?? ""}`)))
  const attachments = createMemo(() => data.attachments().filter(entry => (!images() || imageMime.has(entry.file.mime)) && matches(entry.file.name)))
  return <>
    <Show when={images() && !phone.target.file && !phone.target.messageID}><div class="pd-vista"><PhoneVista/></div></Show>
    <p class="pd-prose">{images() ? "Images in this chat" : "Produced in this Session"}</p>
    <Search label={images() ? "Find an image" : "Find an artifact"} value={query()} onChange={search}/>
    <PageList items={items()}>{item => <PhoneRow title={item.label} detail={item.ownerLabel || item.path} value={displayKindLabel(item.kind)} icon="file" onClick={() => phone.go(image(item.kind) ? "image" : "artifact", data.origin({ itemID: item.key, file: item.path, taskID: item.ownerSessionID }))}/>}</PageList>
    <Show when={attachments().length}><PhoneSection title="Attached files"/>
      <PageList items={attachments()}>{entry => <Show when={imageMime.has(entry.file.mime)} fallback={<div class="pd-embed"><AttachmentDownload file={entry.file}/></div>}>
        <PhoneRow title={entry.file.name} icon="paperclip" value={formatArtifactSize(entry.file.bytes)} onClick={() => phone.go("image", data.origin({ messageID: entry.messageID, itemID: entry.id, revision: entry.file.digest }))}/>
      </Show>}</PageList>
    </Show>
    <Show when={!items().length && !attachments().length}><PhoneNotice>{query() ? "No matching files." : "No matching output in the loaded history."}</PhoneNotice></Show>
    <Show when={data.detail.state().history?.before}><PhoneRow title="Load earlier messages" icon="history" disabled={!data.detail.current() || data.detail.state().history?.status === "loading"} onClick={() => void data.detail.remote.store.loadOlderMessages()}/></Show>
    <PhoneRow title="All files" value="Browse" icon="folder" onClick={() => phone.go("files", data.origin({}))}/>
  </>
}

export function Files(props: PhoneProps) {
  const data = useFiles(props)
  const preview = () => props.id === "artifact" || props.id === "image"
  return <Show when={data.target()} fallback={<NeedChat phone={props} reason="Choose a chat to see the files that belong to it."/>}>
    <Switch>
      <Match when={props.id === "files" && props.target.file && props.target.itemID !== "folder"}><TextFile data={data}/></Match>
      <Match when={props.id === "files"}><Browse data={data}/></Match>
      <Match when={props.id === "image" && data.attachment()} keyed>{item => <Attachment data={data} file={item.file}/>}</Match>
      <Match when={preview() && data.preview()} keyed>{target => {
        const name = untrack(() => relative(target.reference.resolvedPath, data.directory()))
        return <>
          <p class="pd-prose">{target.reference.display}</p>
          <div class="pd-embed"><ArtifactPreview target={target} inline close={props.back}/></div>
          <Show when={name}>{path => <PhoneRow title="Source" icon="file-text" onClick={() => props.go("files", data.origin({ file: path(), itemID: "workspace", messageID: props.target.messageID }))}/>}</Show>
          <Originals data={data} path={target.reference.resolvedPath}/>
        </>
      }}</Match>
      <Match when={true}>
        <Show when={preview() && (props.target.file || props.target.messageID)}><PhoneNotice error>{data.detail.current() ? "This reference is no longer in the loaded history. Select a current file." : "Reconnect to inspect the original file."}</PhoneNotice></Show>
        <Artifacts data={data}/>
      </Match>
    </Switch>
  </Show>
}
