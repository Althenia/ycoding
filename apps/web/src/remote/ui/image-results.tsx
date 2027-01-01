import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount, untrack, useContext } from "solid-js"
import { Icon } from "../../ui/icon"
import { useRemote, type RemoteContextValue } from "../context"
import { imageResults, type ImageOutput, type ImageResult } from "../presentation/image-results"
import type { AssistantPart } from "../projection"
import { downloadAttachment } from "./attachment-download"
import { imageDraftScope } from "./composer-attachment"
import { DotTrail } from "./dot-trail"
import { EvidenceContext } from "./evidence-context"
import { ImagePreview } from "./image"
import { LoadingPlaceholder } from "./loading"
import { previewImageMime } from "./transcript-links"

async function thumbnail(original: Blob, image: ImageOutput, signal: AbortSignal) {
  const header = new Uint8Array(await original.slice(0, 12).arrayBuffer())
  signal.throwIfAborted()
  if (previewImageMime(header) !== image.mime) throw new Error("Invalid image type")
  const bitmap = await createImageBitmap(original)
  try {
    signal.throwIfAborted()
    if (bitmap.width !== image.width || bitmap.height !== image.height) throw new Error("Invalid image dimensions")
    const scale = Math.min(1, 480 / bitmap.width, 360 / bitmap.height)
    const canvas = document.createElement("canvas")
    canvas.width = Math.max(1, Math.round(bitmap.width * scale))
    canvas.height = Math.max(1, Math.round(bitmap.height * scale))
    const context = canvas.getContext("2d")
    if (!context) throw new Error("Image preview unavailable")
    context.drawImage(bitmap, 0, 0, canvas.width, canvas.height)
    return new Promise<Blob>((resolve, reject) => canvas.toBlob(blob => blob ? resolve(blob) : reject(new Error("Image preview unavailable"))))
  } finally { bitmap.close() }
}

type VerifiedImage = { readonly original: Blob; readonly preview: Blob }
type LoadedImage = VerifiedImage & { readonly fullURL: string; readonly url: string }
const remounts = new WeakMap<RemoteContextValue, Map<string, VerifiedImage>>()

function ImageFile(props: { readonly image: ImageOutput; readonly label: string; readonly current: boolean }) {
  const remote = useRemote()
  const evidence = useContext(EvidenceContext)
  const [visible, setVisible] = createSignal(false)
  const [open, setOpen] = createSignal(false)
  const [failed, setFailed] = createSignal(false)
  const [file, setFile] = createSignal<LoadedImage>()
  const draft = () => evidence?.imageDraft()
  const attached = () => draft()?.attached(props.image.uri)
  const scope = createMemo(() => props.current ? imageDraftScope(remote.state()) : undefined)
  const showing = createMemo(() => visible() || open())
  const identity = createMemo(() => JSON.stringify([scope(), remote.store.selectionFence(), props.image]))
  let container: HTMLElement | undefined
  onMount(() => {
    if (!container) return
    if (remounts.get(remote)?.has(identity())) setVisible(true)
    if (!("IntersectionObserver" in window)) { setVisible(true); return }
    const observer = new IntersectionObserver(entries => setVisible(entries.some(item => item.isIntersecting)), {
      root: container.closest(".workspace__scroll"), rootMargin: "300px",
    })
    observer.observe(container)
    onCleanup(() => observer.disconnect())
  })
  createEffect(() => { identity(); setFailed(false); setOpen(false) })
  createEffect(() => {
    const key = identity()
    if (!scope() || !showing() || failed()) return
    const state = remote.store.state()
    const deviceID = state.activeDeviceID
    const sessionID = state.activeSessionID
    if (!deviceID || !sessionID) return
    const input = untrack(() => props.image)
    const attempt = new AbortController()
    const signal = attempt.signal
    let loaded: LoadedImage | undefined
    const show = (image: VerifiedImage) => {
      if (signal.aborted || identity() !== key) return
      loaded = { ...image, fullURL: URL.createObjectURL(image.original), url: URL.createObjectURL(image.preview) }
      setFile(loaded)
    }
    const previous = remounts.get(remote)?.get(key)
    if (previous) show(previous)
    else void remote.store.loadAttachmentFile({ ...input, deviceID, sessionID }, signal).then(async blob => {
      signal.throwIfAborted()
      const original = blob.slice(0, blob.size, input.mime)
      const preview = await thumbnail(original, input, signal)
      show({ original, preview })
    }).catch(() => { if (!signal.aborted && identity() === key) setFailed(true) })
    onCleanup(() => {
      attempt.abort()
      if (loaded) {
        const images = remounts.get(remote) ?? new Map<string, VerifiedImage>()
        if (!remounts.has(remote)) {
          remounts.set(remote, images)
          queueMicrotask(() => remounts.delete(remote))
        }
        images.set(key, { original: loaded.original, preview: loaded.preview })
        setFile(undefined)
        URL.revokeObjectURL(loaded.url)
        URL.revokeObjectURL(loaded.fullURL)
      }
    })
  })
  const attach = () => {
    const loaded = file()
    const owner = scope()
    if (!loaded || !owner || attached()) return
    const image = props.image
    draft()?.add({ id: crypto.randomUUID(), name: image.name, size: image.bytes, mime: image.mime, uri: image.uri,
      generated: { scope: owner, preview: loaded.preview } })
  }
  const download = () => {
    const loaded = file()
    if (loaded && scope()) downloadAttachment(loaded.original, props.image.name)
  }
  const meta = () => [props.image.provider, `${props.image.width} × ${props.image.height}`, props.image.mime.slice(6).toUpperCase(),
    props.image.transparent && "Transparent", props.image.exported === "saved" && "Copy saved"].filter(Boolean).join(" · ")
  return <figure ref={container} class="image-result" aria-label={props.label}>
    <div class="transcript-attachment image-result__preview">
      <Show when={file()} fallback={<Show when={failed() || !scope()} fallback={<LoadingPlaceholder kind="image" label={`Loading image ${props.image.name}`} />}>
        <div class="transcript-image__unavailable" role="status">{scope() ? "Image unavailable" : "Waiting for this Session to reconnect"}
          <Show when={scope()}><button type="button" onClick={() => setFailed(false)}>Retry {props.image.name}</button></Show>
        </div>
      </Show>}>{loaded => <ImagePreview name={props.image.name} src={loaded().url} original={loaded().fullURL} onOpenChange={setOpen} />}</Show>
    </div>
    <figcaption>
      <strong>{props.label}</strong>
      <span>{meta()}</span>
      <Show when={props.image.exported === "failed"}><span class="image-result__warning" role="status">Couldn’t save the copy. The original is still in this Session.</span></Show>
      <div class="image-result__actions" data-copy-skip="">
        <button type="button" class="button button--ghost button--small" aria-label={`Download ${props.image.name}`} disabled={!file() || !scope()} onClick={download}><Icon name="download" size={16} />Download original</button>
        <Show when={draft()}><Show when={!attached()} fallback={<span role="status">Attached to draft</span>}>
          <button type="button" class="button button--ghost button--small" aria-label={`Attach ${props.image.name} to draft`} disabled={!file() || !scope()} onClick={attach}><Icon name="paperclip" size={16} />Attach to draft</button>
        </Show></Show>
      </div>
    </figcaption>
  </figure>
}

export function ImageResults(props: { readonly results: readonly ImageResult[]; readonly part: Extract<AssistantPart, { kind: "tool" }>; readonly messageID: string }) {
  const remote = useRemote()
  const state = remote.state
  const current = createMemo(() => {
    const view = state().view
    if (!view || view.id !== state().activeSessionID) return false
    const message = view.messages.find(item => item.id === props.messageID)
    const part = message?.kind === "assistant" && message.parts.find(item => item.kind === "tool" && item.callID === props.part.callID)
    return !!part && part.kind === "tool" && part.name === props.part.name && (part === props.part || JSON.stringify(imageResults(part)) === JSON.stringify(props.results))
  })
  const pending = () => props.results.some(item => item.pending)
  const interrupted = () => state().view?.status === "interrupted"
  const stopping = () => state().mutations.some(item => item.kind === "interrupt" && item.sessionID === state().activeSessionID && item.state === "sending")
  const canStop = () => current() && imageDraftScope(state()) && state().view?.status === "running" && props.part.providerExecuted === false && props.part.status === "running" && !stopping()
  const stop = () => { if (canStop()) void remote.store.interrupt(state().activeSessionID) }
  return <div class="image-results">
    <For each={props.results.map(item => item.id)}>{id => {
      const entry = () => props.results.find(item => item.id === id)!
      return <Show when={entry().image} fallback={<span class="image-result__status" role="status">
        <Show when={entry().pending && !interrupted()}><DotTrail /></Show>{entry().pending && interrupted() ? "Image request interrupted" : entry().label}
      </span>}>{image => <ImageFile image={image()} label={entry().label} current={current()} />}</Show>
    }}</For>
    <Show when={pending() && !interrupted() && state().view?.status === "running"}>
      <button type="button" class="button button--ghost button--small" disabled={!canStop()} onClick={stop}>{stopping() ? "Stopping…" : "Stop this step"}</button>
    </Show>
  </div>
}
