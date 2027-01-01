import { RemoteLimits } from "@ycoding-ai/remote"
import type { RemoteStoreState } from "../store"
import { previewImageMime } from "./transcript-links"

export type ComposerAttachment = { readonly id: string; readonly name: string; readonly size: number; readonly mime: string; readonly uri: string; readonly generated?: { readonly scope: string; readonly preview: Blob } }

export function imageDraftScope(state: RemoteStoreState) {
  const view = state.view
  if (!state.activeDeviceID || !view || !view.sourceEpoch || view.id !== state.activeSessionID || state.live?.sessionID !== view.id ||
    !state.live.verified || state.live.status !== "live" || state.transport.kind !== "open" || state.connection.kind !== "connected") return undefined
  return JSON.stringify([state.owner?.id, state.activeDeviceID, state.generation, view.id, view.sourceEpoch])
}

export function attachmentCapacitySummary(files: readonly { readonly size: number }[]): string {
  const mib = 1024 * 1024
  const bytes = files.reduce((sum, file) => sum + file.size, 0)
  const total = bytes < mib ? `${bytes} B` : `${Number((bytes / mib).toFixed(2))} MiB`
  return `${files.length}/64 files · ${total} / ${RemoteLimits.maxConnectionAttachmentBytes / mib} MiB · ${RemoteLimits.maxAttachmentBytes / mib} MiB per-file limit`
}

export function attachmentLimit(files: readonly { readonly size: number; readonly name: string }[]): string | undefined {
  if (files.length > 64) return "A message can contain at most 64 files. Remove an attachment before adding another."
  if (files.some((file) => file.size === 0)) return "An empty file cannot be attached."
  if (files.some((file) => file.name.length > 256)) return "Attachment names must be at most 256 characters."
  if (files.some((file) => file.size > RemoteLimits.maxAttachmentBytes)) return "Each attachment must be 20 MiB or smaller."
  if (files.reduce((bytes, file) => bytes + file.size, 0) > RemoteLimits.maxConnectionAttachmentBytes) return "Attachments in one message must total 40 MiB or less."
  return undefined
}

const imageExtensions: Readonly<Record<string, string>> = { png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", webp: "image/webp", gif: "image/gif" }

export function attachmentMime(name: string, reported: string): string {
  if (reported !== "" && reported !== "application/octet-stream") return reported
  return imageExtensions[name.slice(name.lastIndexOf(".") + 1).toLowerCase()] ?? "application/octet-stream"
}

export function attachmentIsImage(item: { readonly name: string; readonly mime: string }): boolean {
  return attachmentMime(item.name, item.mime).startsWith("image/")
}

export async function encodeAttachment(file: File): Promise<ComposerAttachment> {
  const error = attachmentLimit([file])
  if (error) throw new Error(error)
  const bytes = new Uint8Array(await file.arrayBuffer())
  const parts: string[] = []
  for (let offset = 0; offset < bytes.length; offset += 24_576)
    parts.push(btoa(String.fromCharCode(...bytes.subarray(offset, offset + 24_576))))
  const reported = attachmentMime(file.name, file.type)
  const mime = reported === "application/octet-stream" ? previewImageMime(bytes) ?? reported : reported
  return { id: crypto.randomUUID(), name: file.name, size: file.size, mime, uri: `data:${mime};base64,${parts.join("")}` }
}
