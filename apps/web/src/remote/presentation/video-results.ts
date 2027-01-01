import type { AssistantPart, RemoteMessageView } from "../projection"
import { ToolInvocation } from "./tool-invocation"

const stages = {
  queued: "Queued", preparing: "Preparing", submitting: "Submitting", generating: "Generating", paused: "Paused",
  downloading: "Downloading", verifying: "Verifying", completed: "Completed", uncertain: "Submission uncertain",
  interrupted: "Interrupted", cancelled: "Cancelled", failed: "Failed",
}
const operations = { generate: "Generated video", animate: "Frame animation", reference: "Reference video", edit: "Edited video", extend: "Extended video" }
const models = { omni_flash_1_2: "Omni Flash 1.2", veo_3_1_lite: "Veo 3.1 Lite" }
const formats = {
  status: { kind: "json", mime: "application/json", limit: 8192, requiredActions: ["preview"] },
  poster: { kind: "image", mime: "image/jpeg", limit: 1048576, requiredActions: ["preview", "download"] },
  original: { kind: "video", mime: "video/mp4", limit: 134217728, requiredActions: ["preview", "download"] },
} as const
export const videoRange = 524288
const record = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const key = <T extends object>(value: unknown, values: T): value is keyof T => typeof value === "string" && Object.hasOwn(values, value)
const integer = (value: unknown, min = 1, max = Number.MAX_SAFE_INTEGER): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= min && value <= max
const identifier = (value: unknown): value is string => typeof value === "string" && /^vid_[a-f0-9]{32}$/.test(value)

type Tool = Extract<AssistantPart, { kind: "tool" }>
type Media = { readonly artifactID: string; readonly mime: string; readonly bytes: number; readonly digest: string }
type Original = Media & { readonly width: number; readonly height: number; readonly durationMs: number; readonly audio: boolean }
export type VideoJob = {
  readonly jobID: string
  readonly revision: number
  readonly route: "flow"
  readonly operation: keyof typeof operations
  readonly model: keyof typeof models
  readonly aspectRatio: "16:9" | "9:16"
  readonly duration: number
  readonly resolution: "360p" | "720p"
  readonly audio?: boolean
  readonly stage: keyof typeof stages
  readonly progress?: number
  readonly estimatedCredits?: number
  readonly confirmedCredits?: number
  readonly remoteMayContinue?: boolean
  readonly code?: string
  readonly parentJobID?: string
  readonly export?: "saved" | "failed"
  readonly original?: Original
  readonly poster?: Media
}
export type VideoResult = { readonly id: string; readonly label: string; readonly job?: VideoJob }

export function videoFormat(artifactID: string | undefined) {
  if (!artifactID?.startsWith("video:")) return undefined
  const role = /^video:vid_[a-f0-9]{32}:(original|poster|status)$/.exec(artifactID)?.[1]
  if (!key(role, formats)) throw new Error("Invalid video reference")
  return formats[role]
}

const mediaKeys = ["artifactID", "mime", "digest", "bytes"]
const originalKeys = [...mediaKeys, "width", "height", "durationMs", "audio"]
function media(value: unknown, id: string, role: "poster" | "original"): boolean {
  const format = formats[role]
  return record(value) && value.artifactID === `video:${id}:${role}` && value.mime === format.mime && integer(value.bytes, 1, format.limit) &&
    typeof value.digest === "string" && /^[a-f0-9]{64}$/.test(value.digest) && Object.keys(value).every(name => (role === "poster" ? mediaKeys : originalKeys).includes(name))
}

const fields = new Set(["jobID", "revision", "route", "operation", "model", "aspectRatio", "duration", "resolution", "audio", "stage", "progress",
  "estimatedCredits", "confirmedCredits", "remoteMayContinue", "code", "parentJobID", "export", "original", "poster"])

export function isVideoJob(value: unknown): value is VideoJob {
  if (!record(value) || !identifier(value.jobID) || !integer(value.revision) || value.route !== "flow" || !key(value.stage, stages) ||
    !key(value.operation, operations) || !key(value.model, models) || !integer(value.duration, 3, value.operation === "extend" ? 10 : 15) ||
    (value.aspectRatio !== "16:9" && value.aspectRatio !== "9:16") || (value.resolution !== "360p" && value.resolution !== "720p") ||
    (value.audio !== undefined && typeof value.audio !== "boolean") || (value.progress !== undefined && !integer(value.progress, 0, 100)) ||
    (value.estimatedCredits !== undefined && !integer(value.estimatedCredits, 0)) || (value.confirmedCredits !== undefined && !integer(value.confirmedCredits, 0)) ||
    (value.remoteMayContinue !== undefined && typeof value.remoteMayContinue !== "boolean") || (value.code !== undefined && typeof value.code !== "string") ||
    (value.parentJobID !== undefined && (!identifier(value.parentJobID) || value.jobID === value.parentJobID)) ||
    (value.export !== undefined && value.export !== "failed" && value.export !== "saved") || Object.keys(value).some(name => !fields.has(name))) return false
  if (value.model === "veo_3_1_lite" && (value.resolution !== "720p" || ![4, 6, 8].includes(value.duration) || value.operation === "extend" ||
    value.operation === "edit" || value.operation === "reference" && value.duration !== 8)) return false
  if (value.stage !== "completed") return value.poster === undefined && value.original === undefined
  const original = value.original
  return record(original) && media(original, value.jobID, "original") && integer(original.width) && integer(original.height) &&
    original.width * original.height <= 4096 * 2160 && integer(original.durationMs) && typeof original.audio === "boolean" &&
    (value.audio === undefined || original.audio === value.audio) && (value.poster === undefined || media(value.poster, value.jobID, "poster"))
}

export const videoActive = (job: VideoJob) => !["completed", "failed", "interrupted", "uncertain", "cancelled"].includes(job.stage)
export const videoStage = (job: VideoJob) => stages[job.stage]
export const videoOperation = (job: VideoJob) => operations[job.operation]
export const videoModel = (job: VideoJob) => models[job.model]

export function videoFailure(code = "") {
  if (/interrupt|timeout|unknown effect|effect is unknown/i.test(code)) return "Video request interrupted. Check the existing job before taking another action."
  if (/cancel|abort/i.test(code)) return "Video request cancelled"
  if (/quota|credit|rate[ _-]limit/i.test(code)) return "Flow quota or credit limit reached"
  if (/account|sign[ _-]?in|authentication/i.test(code)) return "Check the signed-in Flow account"
  if (/denied|refus|forbidden|permission|policy/i.test(code)) return "Video request refused"
  if (/unsupported|unavailable|unverified|subscription/i.test(code)) return "Video generation unavailable for this model or subscription"
  if (/invalid_video|video_mismatch/i.test(code)) return "The video did not pass verification"
  if (/video_limit/i.test(code)) return "The video exceeds the supported limit"
  if (/download|import/i.test(code)) return "The original could not be imported"
  if (/upload/i.test(code)) return "The selected media could not be uploaded"
  return "Video request failed"
}

function result(id: string, status: string, structured: unknown, error?: string): VideoResult {
  const video = record(structured) ? structured.video : undefined
  const pending = status === "running" || status === "streaming"
  const failed = status === "failed" || status === "error"
  if (isVideoJob(video) && (status === "completed" || pending && videoActive(video) || failed && !videoActive(video) && video.stage !== "completed"))
    return { id: video.jobID, label: `${videoOperation(video)} · ${videoStage(video)}`, job: video }
  if (failed) return { id, label: videoFailure(error) }
  return { id, label: pending && video === undefined ? "Preparing video request" : "Video result unavailable" }
}

export function videoResults(part: Tool): readonly VideoResult[] {
  const local = part.providerExecuted === false
  if (part.name === "video_gen") return [result(part.callID, local || part.status === "streaming" ? part.status : "unknown", local ? part.structured : undefined, part.error)]
  if (part.name !== "execute") return []
  const calls = part.structured?.toolCalls
  const results = new Map<string, VideoResult>()
  if (!Array.isArray(calls) || !calls.length) return part.structured?.video !== undefined ? [{ id: part.callID, label: "Video result unavailable" }] : []
  for (const [index, call] of calls.entries()) {
    if (!record(call) || call.name !== "video_gen") continue
    const id = typeof call.id === "string" && call.id ? call.id : `missing:${index}`
    const named = typeof call.id === "string" && call.id.trim() !== "" && (call.tool === "video_gen" || call.tool === "tools.video_gen")
    const running = part.status === "running" && call.status === "running" && integer(call.index, 0)
    const status = local && named && (running || ToolInvocation.isSettled(call)) && typeof call.status === "string" ? call.status : "unknown"
    const next = result(id, status, call.structured)
    const previous = results.get(next.id)
    if (!previous || next.job && next.job.revision > (previous.job?.revision ?? 0)) results.set(next.id, next)
  }
  return [...results.values()]
}

type Placement = { readonly messageID: string; readonly callID: string; readonly job: VideoJob }
const placements = new WeakMap<readonly RemoteMessageView[], ReadonlyMap<string, Placement>>()

export function placedVideo(messages: readonly RemoteMessageView[], jobID: string) {
  const known = placements.get(messages)
  if (known) return known.get(jobID)
  const jobs = new Map<string, Placement>()
  for (const message of messages) {
    if (message.kind !== "assistant") continue
    for (const part of message.parts) {
      if (part.kind !== "tool") continue
      for (const result of videoResults(part)) {
        const job = result.job
        if (!job) continue
        const current = jobs.get(job.jobID)
        if (!current) jobs.set(job.jobID, { messageID: message.id, callID: part.callID, job })
        if (current && current.job.revision < job.revision) jobs.set(job.jobID, { ...current, job })
      }
    }
  }
  placements.set(messages, jobs)
  return jobs.get(jobID)
}
