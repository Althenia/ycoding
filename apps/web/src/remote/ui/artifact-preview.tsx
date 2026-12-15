import { For, Match, Show, Switch, createEffect, createSignal, onCleanup, onMount } from "solid-js"
import { Portal } from "solid-js/web"
import { Icon } from "../../ui/icon"
import { streamURL } from "../../pwa/artifact-stream"
import { artifactBlob, artifactResponse, artifactType, chunkSize, tableRows, type ArtifactReader } from "../artifact"
import { useRemote } from "../context"
import { ArtifactReport } from "./artifact-report"
import { Markdown } from "./markdown"
import type { ResolvedFileReference } from "./transcript-links"
import "./artifact-preview.css"

export type PreviewTarget = {
  reference: ResolvedFileReference
  deviceID: string
  sessionID: string
  generation: number
  opener: Element | null
  changed: boolean
  chooseLocal: () => void
}

type Content = { mime: string; url?: string; text?: string; download: string }

export function ArtifactPreview(props: { target: PreviewTarget; close: () => void }) {
  const remote = useRemote()
  const target = props.target
  const path = target.reference.resolvedPath
  const filename = path.split(/[\\/]/).at(-1) ?? path
  const identity = { deviceID: target.deviceID, sessionID: target.sessionID, path }
  const [refresh, setRefresh] = createSignal(0)
  const [expanded, setExpanded] = createSignal(false)
  const [content, setContent] = createSignal<Content>()
  const [error, setError] = createSignal<string>()
  const [media, setMedia] = createSignal<string>()
  const [tabMedia, setTabMedia] = createSignal<string>()
  const [popup, setPopup] = createSignal<Window>()
  const [confirm, setConfirm] = createSignal(false)
  const [opening, setOpening] = createSignal(false)
  const [source, setSource] = createSignal(false)
  const [zoom, setZoom] = createSignal(false)
  const html = artifactType(path) === "text/html"
  const reader = (resource?: string): ArtifactReader => (offset, length, signal) =>
    remote.store.readArtifact({ ...identity, resource, offset, length }, signal)
  const message = (reason: unknown) => setError(reason instanceof Error ? reason.message : "Artifact unavailable")
  const openNative = async () => {
    if (opening()) return
    setOpening(true)
    await remote.store.openSessionHtml(identity).then(props.close, message)
    setOpening(false)
    setConfirm(false)
  }
  let closeButton: HTMLButtonElement | undefined
  onMount(() => {
    closeButton?.focus({ preventScroll: true })
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return
      event.stopPropagation()
      if (confirm()) { setConfirm(false); return }
      if (media()) { setMedia(undefined); return }
      props.close()
    }
    window.addEventListener("keydown", escape, true)
    onCleanup(() => {
      window.removeEventListener("keydown", escape, true)
      if (target.opener instanceof HTMLElement && target.opener.isConnected) target.opener.focus({ preventScroll: true })
    })
  })
  const newTab = () => {
    const tab = window.open("about:blank", "_blank")
    if (!tab) { setError("Your browser blocked the preview tab."); return }
    tab.opener = null
    tab.document.title = filename
    for (const style of document.querySelectorAll('style,link[rel="stylesheet"]')) tab.document.head.append(style.cloneNode(true))
    popup()?.close()
    setTabMedia(undefined)
    setPopup(tab)
    tab.addEventListener("pagehide", () => setPopup(current => current === tab ? undefined : current), { once: true })
  }
  createEffect(() => {
    refresh()
    const controller = new AbortController()
    const signal = controller.signal
    const urls: string[] = []
    const url = (blob: Blob) => {
      signal.throwIfAborted()
      const value = URL.createObjectURL(blob)
      urls.push(value)
      return value
    }
    setContent(undefined)
    setMedia(undefined)
    setError(undefined)
    setConfirm(false)
    setSource(false)
    setZoom(false)
    const read = reader()
    const mime = artifactType(path)
    const load = async (): Promise<Content> => {
      const size = (await read(0, 0, signal)).size
      const isMedia = /^(audio|video)\//.test(mime)
      if (size > (isMedia ? 4 : 32) * chunkSize) {
        const stream = await streamURL(range => artifactResponse(read, size, isMedia ? mime : "application/octet-stream", range, signal), signal)
        return { mime, url: isMedia ? stream : undefined, download: stream + "?download" }
      }
      const data = await artifactBlob(read, mime, signal, size)
      const download = url(data.slice(0, size, "application/octet-stream"))
      if (mime === "image/svg+xml") return { mime, download, url: `data:image/svg+xml;charset=utf-8,${encodeURIComponent(await data.text())}` }
      if (mime.startsWith("text/")) return { mime, download, text: await data.text() }
      return { mime, download, url: url(data) }
    }
    void load().then(result => { if (!signal.aborted) setContent(result) }, reason => { if (!signal.aborted) message(reason) })
    onCleanup(() => {
      controller.abort()
      for (const value of urls) URL.revokeObjectURL(value)
      popup()?.close()
    })
  })
  const render = (item: Content, tab?: Window) => <Switch fallback={<p>File exceeds the preview limit. Download the original instead.</p>}>
    <Match when={item.text !== undefined && source()}><pre tabindex="0">{item.text}</pre></Match>
    <Match when={html && item.text !== undefined}>
      <ArtifactReport html={item.text!} filename={filename} reader={reader} play={tab ? setTabMedia : setMedia} fail={setError} close={tab ? () => tab.close() : props.close} />
    </Match>
    <Match when={item.mime === "text/markdown" && item.text !== undefined}><Markdown text={item.text!} /></Match>
    <Match when={item.text !== undefined}><DataTable text={item.text!} separator={item.mime === "text/csv" ? "," : "\t"} /></Match>
    <Match when={item.url && item.mime.startsWith("image/")}><button type="button" class="artifact-preview__image" data-cursor={zoom() ? "action" : "zoom-in"} aria-label="Zoom image" aria-pressed={zoom()} on:click={() => setZoom(!zoom())}><img src={item.url} alt={filename} onError={() => setError("Cannot display this image. Download the original instead.")} /></button></Match>
    <Match when={item.url && item.mime === "application/pdf"}><iframe title={filename} src={item.url} /></Match>
    <Match when={item.url}><Player src={item.url!} type={item.mime} fail={setError} /></Match>
  </Switch>
  return <Portal>
    <section class="artifact-preview" data-expanded={expanded()} aria-label={`Preview ${filename}`}>
      <header>
        <strong title={path}>{filename}</strong>
        <button type="button" class="button button--ghost button--icon" aria-label="Refresh preview" title="Refresh" onClick={() => setRefresh(v => v + 1)}><Icon name="refresh" /></button>
        <button type="button" class="button button--ghost button--icon" aria-label="Open preview in new tab" title="Open in new tab" disabled={!content()} onClick={newTab}><Icon name="external" /></button>
        <button type="button" class="button button--ghost button--icon" aria-label="Full window" title="Full window" aria-pressed={expanded()} onClick={() => setExpanded(!expanded())}><Icon name="maximize" /></button>
        <Show when={content()}>{item => <a class="button button--ghost button--icon" aria-label="Download original" title="Download original" href={item().download} download={filename}><Icon name="download" /></a>}</Show>
        <button type="button" ref={closeButton} class="button button--ghost button--icon" aria-label="Close preview" title="Close" onClick={props.close}><Icon name="close" /></button>
      </header>
      <Show when={error()}>{reason => <p role="alert">{reason()}</p>}</Show>
      <Show when={error() && !content() && target.opener?.isConnected}>
        <button type="button" class="button button--ghost" onClick={() => { props.close(); target.chooseLocal() }}>Choose file on this device</button>
      </Show>
      <Show when={confirm()}><div class="artifact-preview__actions"><span>The Session machine may be a different device. Interactive content can access the network and local resources under the default application's permissions.</span>
        <button class="button" type="button" disabled={opening()} onClick={() => void openNative()}>Open on Session machine</button>
        <button class="button button--ghost" type="button" disabled={opening()} onClick={() => setConfirm(false)}>Cancel</button></div></Show>
      <div class="artifact-preview__body">
        <Show when={content()} keyed fallback={!error() && <p role="status">Loading {filename}…</p>}>{item => render(item)}</Show>
        <Show when={media()} keyed>{resource => <ReportMedia read={reader(resource)} resource={resource} close={() => setMedia(undefined)} />}</Show>
      </div>
      <Show when={html || target.changed || content()?.text !== undefined}><div class="artifact-preview__actions">
        <Show when={content()?.text !== undefined}><button type="button" class="button button--ghost" aria-pressed={source()} onClick={() => setSource(!source())}>{source() ? "Rendered" : "Source"}</button></Show>
        <Show when={target.changed}><button type="button" class="button button--ghost" onClick={() => { props.close(); window.dispatchEvent(new CustomEvent("ycoding:open-companion", { detail: "changes" })) }}>Changes</button></Show>
        <Show when={html}><button type="button" class="button button--ghost" onClick={() => setConfirm(true)}>Open on Session machine…</button></Show>
      </div></Show>
    </section>
    <Show when={popup()} keyed>{tab => <Portal mount={tab.document.body}>
      <div class="artifact-preview" data-expanded="true">
        <div class="artifact-preview__body">
          <Show when={content()} keyed>{item => render(item, tab)}</Show>
          <Show when={tabMedia()} keyed>{resource => <ReportMedia read={reader(resource)} resource={resource} close={() => setTabMedia(undefined)} />}</Show>
        </div>
      </div>
    </Portal>}</Show>
  </Portal>
}

function Player(props: { src: string; type: string; fail: (reason: string) => void }) {
  const fail = () => props.fail("Cannot play this format or stream. Download the original instead.")
  return props.type.startsWith("video/") ? <video controls playsinline preload="metadata" src={props.src} onError={fail} /> : <audio controls preload="metadata" src={props.src} onError={fail} />
}

function ReportMedia(props: { read: ArtifactReader; resource: string; close: () => void }) {
  const [src, setSrc] = createSignal<string>()
  const [error, setError] = createSignal<string>()
  const type = artifactType(props.resource)
  const controller = new AbortController()
  const signal = controller.signal
  onMount(() => {
    void props.read(0, 0, signal).then(async result => {
      const url = await streamURL(range => artifactResponse(props.read, result.size, type, range, signal), signal)
      if (!signal.aborted) setSrc(url)
    }).catch((reason: unknown) => setError(reason instanceof Error ? reason.message : "Media unavailable"))
  })
  onCleanup(() => controller.abort())
  return <div class="artifact-preview__media">
    <button type="button" class="button button--ghost" on:click={props.close}>Back to report</button>
    <Show when={error()}>{reason => <p role="alert">{reason()}</p>}</Show>
    <Show when={src()}>{url => <><Player src={url()} type={type} fail={setError} /><a class="button button--ghost" href={url() + "?download"} download={props.resource.split("/").at(-1)}>Download</a></>}</Show>
  </div>
}

function DataTable(props: { text: string; separator: "," | "\t" }) {
  const rows = tableRows(props.text, props.separator)
  if (!rows) return <pre tabindex="0">{props.text}</pre>
  return <table><tbody><For each={rows}>{(row, i) => <tr><For each={row}>{cell => i() === 0 ? <th>{cell}</th> : <td>{cell}</td>}</For></tr>}</For></tbody></table>
}
