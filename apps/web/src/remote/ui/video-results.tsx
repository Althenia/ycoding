import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount, untrack, useContext } from "solid-js"
import { Portal } from "solid-js/web"
import { streamURL } from "../../pwa/artifact-stream"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { chunkSize, formatArtifactSize } from "../artifact"
import { useRemote } from "../context"
import { placedVideo, videoActive, videoFailure, videoModel, videoOperation, videoStage, type VideoJob, type VideoResult } from "../presentation/video-results"
import type { AssistantPart } from "../projection"
import { videoBlob, videoStatus, videoStream, type VideoSource } from "../video-artifact"
import { Player } from "./artifact-preview"
import { downloadAttachment } from "./attachment-download"
import { imageDraftScope } from "./composer-attachment"
import { DotTrail } from "./dot-trail"
import { EvidenceContext } from "./evidence-context"
import { createDocumentVisibility } from "./visibility"
import "./video-results.css"

type Source = VideoSource & { readonly scope: string }
type Original = NonNullable<VideoJob["original"]>
const streamThreshold = 4 * chunkSize
const button = "button button--ghost button--small"

function VideoViewer(props: { readonly opener: HTMLButtonElement; readonly source: Source; readonly file: Original; readonly close: () => void; readonly fail: (error: unknown) => void }) {
  const [url, setURL] = createSignal<string>()
  const [error, setError] = createSignal<string>()
  const transfer = new AbortController()
  const signal = transfer.signal
  const failed = (reason: unknown) => { if (!signal.aborted) props.fail(reason) }
  onMount(() => {
    const file = props.file
    const start = async () => {
      if (file.bytes > streamThreshold) return streamURL(await videoStream(props.source, file, signal, failed), signal)
      const blob = await videoBlob(props.source, file, signal)
      signal.throwIfAborted()
      return URL.createObjectURL(blob)
    }
    void start().then(value => {
      if (!signal.aborted) setURL(value)
      if (signal.aborted && value.startsWith("blob:")) URL.revokeObjectURL(value)
    }, failed)
  })
  onCleanup(() => {
    transfer.abort()
    const value = url()
    if (value?.startsWith("blob:")) URL.revokeObjectURL(value)
  })
  const ready = (media: HTMLVideoElement) => {
    const file = props.file
    if (media.videoWidth !== file.width || media.videoHeight !== file.height || !Number.isFinite(media.duration) || Math.abs(media.duration * 1000 - file.durationMs) > 250) {
      failed(new Error("Video metadata changed"))
      return
    }
    if (document.activeElement === media.closest("dialog")?.querySelector(".overlay__close")) media.focus({ preventScroll: true })
  }
  return <Portal><Modal label="Video" class="overlay--dialog transcript-lightbox video-player" returnFocus={props.opener}
    onDismiss={() => transfer.abort()} onClose={props.close}>
    <Show when={url() && !error()} fallback={<p class="video-player__notice" role="status">{error() ?? "Loading video…"}</p>}>
      <Player type={props.file.mime} src={url()!} onReady={ready} fail={setError} />
    </Show>
  </Modal></Portal>
}

function VideoCard(props: { readonly job: VideoJob }) {
  const remote = useRemote()
  const evidence = useContext(EvidenceContext)
  const visible = createDocumentVisibility()
  const [inView, setInView] = createSignal(false)
  const [verified, setVerified] = createSignal<{ readonly source: Source; readonly job: VideoJob }>()
  const [issue, setIssue] = createSignal<string>()
  const [poster, setPoster] = createSignal<string>()
  const [opener, setOpener] = createSignal<HTMLButtonElement>()
  const [downloading, setDownloading] = createSignal(false)
  let card: HTMLElement | undefined
  let transfer: AbortController | undefined
  const scope = createMemo(() => visible() && evidence?.active() ? imageDraftScope(remote.state()) : undefined)
  const source = createMemo(() => {
    const key = scope()
    const state = remote.store.state()
    if (!key || !state.activeDeviceID || !state.activeSessionID) return undefined
    return { deviceID: state.activeDeviceID, sessionID: state.activeSessionID, store: remote.store, scope: key }
  })
  const job = createMemo(() => {
    const latest = verified()
    return latest && latest.source === source() && latest.job.revision >= props.job.revision ? latest.job : props.job
  })
  const ready = createMemo(() => {
    const latest = verified()
    return !issue() && latest?.source === source() && latest?.job === job() ? latest?.source : undefined
  })
  const draft = () => evidence?.videoDraft()
  const active = () => videoActive(job())
  const denied = () => issue() === "Video access denied" || issue() === "Video not found"
  const fail = (reason: unknown) => {
    const message = reason instanceof Error ? reason.message : undefined
    setIssue(message === "Video access denied" || message === "Video not found" ? message : "Couldn’t verify this video. Refresh its status.")
  }
  onMount(() => {
    if (!card) return
    if (!("IntersectionObserver" in window)) { setInView(true); return }
    const observer = new IntersectionObserver(entries => setInView(entries.at(-1)?.isIntersecting === true), { root: card.closest(".workspace__scroll") })
    observer.observe(card)
    onCleanup(() => observer.disconnect())
  })
  createEffect(() => { source(); setIssue(undefined); setVerified(undefined) })
  const version = createMemo(() => props.job.revision)
  createEffect(() => {
    const owner = source()
    const revision = version()
    if (!owner || !inView() || issue()) return
    const known = untrack(verified)
    if (known?.source === owner && known.job.revision >= revision && !videoActive(known.job)) return
    const controller = new AbortController()
    const signal = controller.signal
    let timer: ReturnType<typeof setTimeout> | undefined
    const check = () => {
      const previous = untrack(job)
      void videoStatus(owner, previous, signal).then(next => {
        if (signal.aborted || owner !== source()) return
        setVerified({ source: owner, job: next })
        if (videoActive(next)) timer = setTimeout(check, next.stage === "paused" ? 5000 : 2000)
      }, reason => { if (!signal.aborted && owner === source()) fail(reason) })
    }
    check()
    onCleanup(() => { clearTimeout(timer); controller.abort() })
  })
  const original = createMemo(() => job().original)
  const preview = createMemo(() => job().poster)
  createEffect(() => {
    const owner = ready()
    const image = preview()
    if (!owner || !image) return
    const controller = new AbortController()
    const signal = controller.signal
    let url: string | undefined
    void videoBlob(owner, image, signal).then(data => {
      if (signal.aborted || owner !== ready()) return
      url = URL.createObjectURL(data)
      setPoster(url)
    }, reason => { if (!signal.aborted) fail(reason) })
    onCleanup(() => {
      controller.abort()
      if (url) URL.revokeObjectURL(url)
      setPoster(undefined)
    })
  })
  createEffect(() => {
    ready()
    original()
    onCleanup(() => {
      transfer?.abort()
      setDownloading(false)
      setOpener(undefined)
    })
  })
  const download = () => {
    const owner = ready()
    const file = original()
    if (!owner || !file || downloading()) return
    transfer?.abort()
    const controller = new AbortController()
    transfer = controller
    const signal = controller.signal
    const valid = () => !signal.aborted && ready() === owner && original() === file
    const failed = (reason: unknown) => { if (valid()) fail(reason) }
    const start = async () => {
      if (file.bytes <= streamThreshold) {
        const blob = await videoBlob(owner, file, signal)
        if (valid()) downloadAttachment(blob, "video.mp4")
        return
      }
      const stream = await videoStream(owner, file, signal, failed)
      const url = await streamURL(stream, signal)
      if (!valid()) return
      const link = document.createElement("a")
      link.download = "video.mp4"
      link.href = url + "?download"
      link.click()
    }
    setDownloading(true)
    void start().catch(failed).finally(() => { if (valid()) setDownloading(false) })
  }
  const prepare = (action: string) => {
    const owner = ready()
    if (owner) draft()?.add(owner.scope, `${action} video job ${job().jobID} with video_gen`)
  }
  const settings = () => {
    const value = job()
    const audio = value.original?.audio ?? value.audio
    return ["Google Flow", videoModel(value), `${value.operation === "extend" ? "+" : ""}${value.duration} s`, value.aspectRatio, value.resolution,
      audio === undefined ? undefined : audio ? "Audio on" : "Audio off"].filter(Boolean).join(" · ")
  }
  const credits = () => [job().estimatedCredits !== undefined && `${job().estimatedCredits} credits estimated`,
    job().confirmedCredits !== undefined && `${job().confirmedCredits} credits confirmed`].filter(Boolean).join(" · ")
  const action = (title: string, verb: string, label = title) => <button type="button" class={button} aria-label={title}
    aria-description="Add to the current draft without sending" disabled={!ready() || !draft()} onClick={() => prepare(verb)}>{label}</button>
  return <figure ref={card} class="video-result" aria-label="Video job">
    <Show when={original() && !denied()}>
      <button type="button" class="video-result__poster" aria-label="Play video" disabled={!ready()} data-copy-skip=""
        onClick={event => { if (ready()) setOpener(event.currentTarget) }}>
        <Show when={poster()}>{src => <img alt="" src={src()} onError={() => fail(new Error("Invalid video poster"))} />}</Show>
        <span><Icon name="play" /></span>
      </button>
    </Show>
    <figcaption>
      <div class="video-result__heading">
        <strong>{videoOperation(job())}</strong>
        <span class="video-result__status" role="status" data-stage={job().stage}>
          <Show when={active() && job().stage !== "paused" && ready() && inView()}><DotTrail /></Show>
          {videoStage(job())}{active() && job().progress !== undefined ? ` · ${job().progress}%` : ""}
        </span>
      </div>
      <span>{settings()}</span>
      <Show when={original()}>{file => <span>{[`${file().width} × ${file().height}`, `${Number((file().durationMs / 1000).toFixed(2))} s`, "MP4", formatArtifactSize(file().bytes), job().export === "saved" && "Copy saved"].filter(Boolean).join(" · ")}</span>}</Show>
      <Show when={credits()}><span>{credits()}</span></Show>
      <Show when={job().export === "failed"}><span class="video-result__warning">Couldn’t save the copy. The original is still in this Session.</span></Show>
      <Show when={job().stage === "paused"}><span>Finish the requested step in Chrome before resuming.</span></Show>
      <Show when={job().stage === "failed" && job().code}><span class="video-result__error">{videoFailure(job().code)}</span></Show>
      <Show when={job().stage === "uncertain" || job().stage === "interrupted"}><span>Check the existing job. No new request was sent.</span></Show>
      <Show when={job().remoteMayContinue}><span class="video-result__warning">Flow may still be working and may use credits.</span></Show>
      <Show when={issue()}><span class="video-result__error" role="status">{issue()}</span></Show>
      <Show when={!denied()}><div class="video-result__actions" data-copy-skip="">
        <Show when={issue()}><button type="button" class={button} disabled={!source()} onClick={() => {
          setVerified(undefined)
          setIssue(undefined)
        }}>Refresh status</button></Show>
        <Show when={active()}>{action("Cancel video job", "Cancel")}</Show>
        <Show when={job().stage === "paused" || job().stage === "uncertain" || job().stage === "interrupted"}>{action("Resume video job", "Resume", "Resume")}</Show>
        <Show when={original()}>
          <button type="button" class={button} aria-label="Download original" aria-busy={downloading()} disabled={!ready() || downloading()} onClick={download}>
            <Icon name="download" size={16} />{downloading() ? "Downloading…" : "Download original"}
          </button>
          {action("Save video", "Save original", "Save")}
          <Show when={job().model === "omni_flash_1_2"}>{action("Edit video", "Edit", "Edit")}{action("Extend video", "Extend", "Extend")}</Show>
        </Show>
      </div></Show>
    </figcaption>
    <Show when={opener() && ready() && original()} keyed>{file => <VideoViewer opener={opener()!} source={ready()!} file={file} close={() => setOpener(undefined)} fail={fail} />}</Show>
  </figure>
}

export function VideoResults(props: { readonly results: readonly VideoResult[]; readonly part: Extract<AssistantPart, { kind: "tool" }>; readonly messageID: string }) {
  const remote = useRemote()
  return <div class="video-results"><For each={props.results.map(result => result.id)}>{id => {
    const entry = () => props.results.find(result => result.id === id)
    const placed = createMemo(() => {
      const view = remote.state().view
      if (!view || view.id !== remote.state().activeSessionID || !entry()?.job) return undefined
      const current = placedVideo(view.messages, id)
      return current?.messageID === props.messageID && current.callID === props.part.callID ? current.job : undefined
    })
    return <Show when={placed()} fallback={<Show when={!entry()?.job}><span class="video-result__status" role="status">{entry()?.label}</span></Show>}>
      {job => <VideoCard job={job()} />}
    </Show>
  }}</For></div>
}
