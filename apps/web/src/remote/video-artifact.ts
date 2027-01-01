import { artifactBlob, artifactResponse, type ArtifactReader } from "./artifact"
import { isVideoJob, videoRange, type VideoJob } from "./presentation/video-results"
import type { RemoteStore } from "./store"

export type VideoSource = { readonly deviceID: string; readonly sessionID: string; readonly store: Pick<RemoteStore, "resolveArtifact" | "readArtifact"> }
type VideoFile = NonNullable<VideoJob["original"] | VideoJob["poster"]>

async function open(source: VideoSource, artifactID: string, signal: AbortSignal) {
  signal.throwIfAborted()
  const reference = { deviceID: source.deviceID, sessionID: source.sessionID, artifactID }
  const resolved = await source.store.resolveArtifact(reference, signal)
  signal.throwIfAborted()
  const read: ArtifactReader = (offset, length, cancel) => source.store.readArtifact({ ...reference, path: resolved.resolvedPath,
    offset, length, expectedRevision: resolved.revision }, cancel)
  return { read, size: resolved.size, revision: resolved.revision, mime: resolved.mime }
}

export async function videoStatus(source: VideoSource, current: VideoJob, signal: AbortSignal) {
  const file = await open(source, `video:${current.jobID}:status`, signal)
  const json = await artifactBlob(file.read, file.mime, signal, file.size, file.revision, videoRange)
  const text = new TextDecoder("utf-8", { fatal: true }).decode(await json.arrayBuffer())
  signal.throwIfAborted()
  const next: unknown = JSON.parse(text)
  if (!isVideoJob(next) || next.revision < current.revision || next.jobID !== current.jobID || next.operation !== current.operation ||
    next.model !== current.model || next.resolution !== current.resolution || next.duration !== current.duration || next.aspectRatio !== current.aspectRatio ||
    (current.audio !== undefined && current.audio !== next.audio) || (current.parentJobID !== undefined && current.parentJobID !== next.parentJobID) ||
    (current.original && next.original?.digest !== current.original.digest) || (current.poster && next.poster?.digest !== current.poster.digest) ||
    (next.revision === current.revision && !sameReceipt(current, next))) throw new Error("Video status changed")
  return next
}

function sameReceipt(current: VideoJob, next: VideoJob) {
  return current.stage === next.stage && current.audio === next.audio && current.progress === next.progress && current.export === next.export &&
    current.confirmedCredits === next.confirmedCredits && current.estimatedCredits === next.estimatedCredits && current.remoteMayContinue === next.remoteMayContinue &&
    current.code === next.code && current.parentJobID === next.parentJobID && current.original?.digest === next.original?.digest && current.poster?.digest === next.poster?.digest
}

async function openMedia(source: VideoSource, file: VideoFile, signal: AbortSignal) {
  const opened = await open(source, file.artifactID, signal)
  if (opened.size !== file.bytes || opened.mime !== file.mime) throw new Error("Video format changed")
  return opened
}

export async function videoBlob(source: VideoSource, file: VideoFile, signal: AbortSignal) {
  const opened = await openMedia(source, file, signal)
  const blob = await artifactBlob(opened.read, opened.mime, signal, opened.size, opened.revision, videoRange)
  const bytes = await blob.arrayBuffer()
  signal.throwIfAborted()
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes))
  signal.throwIfAborted()
  if (Array.from(hash, byte => byte.toString(16).padStart(2, "0")).join("") !== file.digest) throw new Error("Video digest changed")
  return blob
}

export async function videoStream(source: VideoSource, file: VideoFile, signal: AbortSignal, report: (reason: unknown) => void) {
  const opened = await openMedia(source, file, signal)
  const read: ArtifactReader = async (offset, length, cancel) => opened.read(offset, length, cancel).catch((error: unknown) => {
    if (!signal.aborted && !cancel.aborted) report(error)
    throw error
  })
  return (range: string | null) => artifactResponse(read, file.bytes, file.mime, range, signal, opened.revision, videoRange)
}
