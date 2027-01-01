import { maxFlowVideo } from "./flow.js"

const failed = { state: "failed", code: "download" }
const interrupted = { state: "failed", code: "interrupted" }
const pending = { state: "downloading" }
const requiredDownloadMethods = ["download", "search", "cancel"]
const validID = (id) => Number.isSafeInteger(id) && id >= 0

export async function hasDownloadsPermission(api) {
  if (typeof api?.permissions?.contains !== "function") return false
  const granted = await api.permissions.contains({ permissions: ["downloads"] }).catch(() => false)
  return granted === true && requiredDownloadMethods.every((method) => typeof api.downloads?.[method] === "function")
}

export async function stopFlowDownload(target, downloads) {
  const transfer = target.flowDownload
  if (!transfer) return
  delete target.flowDownload
  clearTimeout(transfer.timer)
  if (validID(transfer.id) && typeof downloads?.cancel === "function") await downloads.cancel(transfer.id).catch(() => {})
}

export async function startFlowDownload(target, downloads, request, href, fence) {
  if (target.flowDownload || typeof downloads?.download !== "function" || typeof downloads?.cancel !== "function" ||
    typeof href !== "string" || href.length > 8192 || !URL.canParse(href)) return failed
  const url = new URL(href)
  if (url.href !== href || url.protocol !== "https:" || url.username || url.password || url.hash || url.origin !== target.origin ||
    !/\.mp4$/i.test(url.pathname) || /[\s\\#]/u.test(href)) return failed
  const transfer = { jobID: request.jobID, transferID: request.transferID, account: request.account, project: request.project,
    item: request.item, href, filename: `YCoding/${request.transferID}.mp4` }
  fence()
  target.flowDownload = transfer
  transfer.timer = setTimeout(() => {
    if (target.flowDownload === transfer) void stopFlowDownload(target, downloads)
  }, 120_000)
  transfer.timer.unref?.()
  const id = await downloads.download({ url: href, filename: transfer.filename, saveAs: false, conflictAction: "uniquify" }).catch(() => undefined)
  if (target.flowDownload !== transfer) {
    if (validID(id) && typeof downloads?.cancel === "function") await downloads.cancel(id).catch(() => {})
    return interrupted
  }
  if (!validID(id)) {
    await stopFlowDownload(target, downloads)
    return failed
  }
  transfer.id = id
  fence()
  return pending
}

export async function checkFlowDownload(target, downloads, request, fence) {
  const transfer = target.flowDownload
  if (!transfer || !validID(transfer.id) || ["transferID", "jobID", "account", "project", "item"].some((key) => transfer[key] !== request[key])) return failed
  if (typeof downloads?.search !== "function") {
    await stopFlowDownload(target, downloads)
    return failed
  }
  fence()
  const records = await downloads.search({ id: transfer.id }).catch(() => undefined)
  fence()
  if (target.flowDownload !== transfer) return interrupted
  const file = Array.isArray(records) && records.length === 1 ? records[0] : undefined
  const exact = file?.id === transfer.id && file.url === transfer.href && (!file.finalUrl || file.finalUrl === transfer.href) &&
    file.incognito === false && !file.paused && !file.error && file.danger === "safe" &&
    (!file.filename || file.filename.endsWith(`/Downloads/${transfer.filename}`)) && (!file.mime || file.mime === "video/mp4") &&
    [file.bytesReceived, file.totalBytes, file.fileSize].every((n) => Number.isSafeInteger(n) && n >= -1 && n <= maxFlowVideo)
  if (exact && file.state === "in_progress") return pending
  if (file?.state === "in_progress" || file?.id !== transfer.id) await stopFlowDownload(target, downloads)
  clearTimeout(transfer.timer)
  delete target.flowDownload
  if (file?.id === transfer.id && file.state === "interrupted") return interrupted
  if (!exact || file.state !== "complete" || !file.filename || file.exists !== true || file.mime !== "video/mp4" ||
    file.finalUrl !== transfer.href || file.fileSize < 1 || file.bytesReceived !== file.fileSize || file.totalBytes !== file.fileSize) return failed
  return { state: "downloaded", transferID: transfer.transferID, bytes: file.fileSize }
}
