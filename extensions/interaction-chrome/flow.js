export { flowPage } from "./flow-page.js"

const fields = (value, required, optional = []) => !!value && typeof value === "object" && !Array.isArray(value) &&
  required.every((key) => Object.hasOwn(value, key)) && Object.keys(value).every((key) => required.includes(key) || optional.includes(key))
const number = (value, min, max) => Number.isSafeInteger(value) && min <= value && value <= max
const key = (value) => typeof value === "string" && /^[a-f0-9]{64}$/.test(value)
const transfer = (value) => typeof value === "string" && /^[a-f0-9]{32}$/.test(value)
const quality = (value) => value === "360p" || value === "720p"
const credit = (value) => number(value, 0, 2_147_483_647)
const imageMimes = new Set(["image/png", "image/jpeg", "image/webp"])
const limits = { first: 0, last: 1, source: 0 }
const maxChunk = 147_456
export const maxFlowVideo = 128 * 1024 * 1024
export const flowJobID = (value) => typeof value === "string" && /^vid_[0-9a-f]{32}$/.test(value)

export function flowURL(raw) {
  if (typeof raw !== "string" || raw.length > 512 || !URL.canParse(raw)) return undefined
  const url = new URL(raw)
  if (raw !== url.href || url.username || url.password || url.search || url.hash || /[?#]/.test(raw)) return undefined
  if (url.origin !== "https://labs.google") return undefined
  return /^\/fx\/tools\/flow(?:\/project\/[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12})?$/.test(url.pathname) ? url : undefined
}

function settings(value) {
  if (!fields(value, ["operation", "model", "duration", "resolution", "aspectRatio", "outputs"], ["audio"]) ||
    !["generate", "animate", "reference", "edit", "extend"].includes(value.operation) || value.outputs !== 1 ||
    !["16:9", "9:16"].includes(value.aspectRatio) || !quality(value.resolution) ||
    (Object.hasOwn(value, "audio") && typeof value.audio !== "boolean")) return false
  if (value.model === "omni_flash_1_2") return number(value.duration, 3, value.operation === "extend" ? 10 : 15)
  return value.model === "veo_3_1_lite" && value.resolution === "720p" && [4, 6, 8].includes(value.duration) &&
    (value.operation === "generate" || value.operation === "animate" || value.operation === "reference" && value.duration === 8)
}

export function flowRole(operation, index) {
  if (operation === "animate") return ["first", "last"][index]
  if (operation === "reference" && index < 3) return "reference"
  if ((operation === "edit" || operation === "extend") && index < 4) return index === 0 ? "source" : "reference"
  return undefined
}

function inputs(value, operation) {
  return Array.isArray(value) && value.length <= 4 && (operation === "generate" ? !value.length : value.length > 0) &&
    value.every((input, index) => input?.index === index && input.role !== undefined && input.role === flowRole(operation, index) &&
      (fields(input, ["index", "role", "digest"]) && key(input.digest) ||
       input.role === "source" && fields(input, ["index", "role", "item"]) && key(input.item)))
}

export function flowChunkSize(data) {
  if (typeof data !== "string" || !data.length || data.length > maxChunk / 3 * 4 || data.length % 4 ||
    !/^[a-zA-Z0-9+/]+={0,2}$/.test(data)) return 0
  if (data.endsWith("==")) return /[AQgw]==$/.test(data) ? data.length / 4 * 3 - 2 : 0
  if (data.endsWith("=")) return /[AEIMQUYcgkosw048]=$/.test(data) ? data.length / 4 * 3 - 1 : 0
  return data.length / 4 * 3
}

export function validFlowRequest(flow) {
  if (!flowJobID(flow?.jobID)) return false
  const exact = (required, optional) => fields(flow, ["jobID", "kind", ...required], optional)
  if (flow.kind === "prepare") return exact(["settings"], ["account", "project", "resume"]) && settings(flow.settings) &&
    (!Object.hasOwn(flow, "resume") || flow.resume === true && key(flow.account) && key(flow.project)) &&
    (!Object.hasOwn(flow, "account") || key(flow.account)) && (!Object.hasOwn(flow, "project") || key(flow.project))
  if (flow.kind === "uploadChunk") {
    const size = flowChunkSize(flow.data)
    return exact(["transferID", "offset", "data"]) && transfer(flow.transferID) &&
      number(flow.offset, 0, maxFlowVideo - 1) && size > 0 && flow.offset + size <= maxFlowVideo
  }
  if (flow.kind === "uploadEnd") return exact(["transferID"]) && transfer(flow.transferID)
  if (!key(flow.account) || !key(flow.project)) return false
  const scoped = (keys, optional) => exact(["account", "project", ...keys], optional)
  if (flow.kind === "uploadStart") return scoped(["transferID", "index", "role", "mime", "bytes", "digest"]) &&
    transfer(flow.transferID) && key(flow.digest) && number(flow.index, 0, 3) &&
    (flow.role === "reference" || typeof flow.role === "string" && Object.hasOwn(limits, flow.role) && limits[flow.role] === flow.index) &&
    (flow.role === "source" ? flow.mime === "video/mp4" && number(flow.bytes, 1, maxFlowVideo) :
      imageMimes.has(flow.mime) && number(flow.bytes, 1, 20 * 1024 * 1024))
  if (flow.kind === "stage") return scoped(["prompt", "settings", "estimate", "inputs"]) && typeof flow.prompt === "string" &&
    !!flow.prompt.trim() && !/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/u.test(flow.prompt) &&
    new TextEncoder().encode(flow.prompt).length <= 16 * 1024 && credit(flow.estimate) && settings(flow.settings) &&
    inputs(flow.inputs, flow.settings.operation)
  if (flow.kind === "submit") return scoped(["proof"]) && key(flow.proof)
  if (flow.kind === "track") return scoped([], ["item"]) && (!Object.hasOwn(flow, "item") || key(flow.item))
  if (!key(flow.item)) return false
  if (flow.kind === "select") return scoped(["item", "index", "role"]) && flow.index === 0 && flow.role === "source"
  if (flow.kind === "cancel") return scoped(["item"])
  if (flow.kind === "download") return scoped(["item", "resolution", "transferID"]) && quality(flow.resolution) && transfer(flow.transferID)
  return flow.kind === "downloadStatus" && scoped(["item", "transferID"]) && transfer(flow.transferID)
}

const failures = new Set(["invalid", "policy", "unsupported", "access", "credits", "settings", "account", "project", "ambiguous",
  "stale", "transfer", "preview", "download", "interrupted", "cancelled", "generation", "unavailable"])
const pauses = new Set(["user_takeover", "sensitive", "captcha", "dialog", "foreground_required", "file_chooser"])

export function validFlowResult(flow, result) {
  const shape = (required = [], optional) => fields(result, ["state", ...required], optional)
  if (result?.state === "paused") return shape(["reason"]) && pauses.has(result.reason)
  if (result?.state === "failed") return shape(["code"]) && failures.has(result.code)
  if (!result || typeof result !== "object") return false
  if (flow.kind === "prepare") {
    if (result.state === "preparing") return shape() || shape(["pathname"]) && typeof result.pathname === "string" &&
      result.pathname.startsWith("/fx/tools/flow/project/") && !!flowURL("https://labs.google" + result.pathname)
    if (flow.resume) return result.state === "ready" && shape(["account", "project"]) && result.account === flow.account && result.project === flow.project
    return result.state === "ready" && shape(["account", "project", "settings", "estimate", "remaining", "subscription", "paid"]) &&
      key(result.account) && key(result.project) && (!flow.account || flow.account === result.account) && (!flow.project || flow.project === result.project) &&
      settings(result.settings) && typeof result.settings.audio === "boolean" && Object.keys(flow.settings).every((k) => result.settings[k] === flow.settings[k]) &&
      result.subscription === true && result.paid === false && credit(result.estimate) && credit(result.remaining) && result.remaining >= result.estimate
  }
  if (flow.kind === "uploadStart" || flow.kind === "uploadChunk") return result.state === "uploading" && shape(["offset"]) &&
    result.offset === (flow.kind === "uploadStart" ? 0 : flow.offset + flowChunkSize(flow.data))
  if (flow.kind === "uploadEnd") return result.state === "uploaded" && shape(["index", "digest"]) && key(result.digest) && number(result.index, 0, 3)
  if (flow.kind === "select") return result.state === "selected" && shape(["index", "item"]) && result.item === flow.item && result.index === flow.index
  if (flow.kind === "stage") return result.state === "staged" && shape(["proof"]) && key(result.proof)
  if (flow.kind === "submit") return result.state === "uncertain" && shape() || result.state === "submitted" &&
    shape([], ["item"]) && (!Object.hasOwn(result, "item") || key(result.item))
  if (flow.kind === "track") {
    if (result.state === "uncertain") return shape()
    if (flow.item && result.item !== flow.item) return false
    if (result.state === "generating") return shape([], ["item", "progress"]) && (!Object.hasOwn(result, "item") || key(result.item)) &&
      (!Object.hasOwn(result, "progress") || number(result.progress, 0, 100))
    return result.state === "complete" && shape(["item"], ["credits"]) && key(result.item) && (!Object.hasOwn(result, "credits") || credit(result.credits))
  }
  if (flow.kind === "cancel") return result.state === "cancelled" && shape()
  if (flow.kind === "download") return ["selecting", "downloading"].includes(result.state) && shape()
  return flow.kind === "downloadStatus" && (result.state === "downloading" && shape() || result.state === "downloaded" &&
    shape(["bytes", "transferID"]) && result.transferID === flow.transferID && number(result.bytes, 1, maxFlowVideo))
}
