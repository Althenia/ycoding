import { RemoteLimits } from "@ycoding-ai/remote"
import type { AssistantPart, MessageAttachment } from "../projection"
import { ToolInvocation } from "./tool-invocation"

type Tool = Extract<AssistantPart, { kind: "tool" }>
export type ImageOutput = MessageAttachment & {
  readonly uri: string
  readonly width: number
  readonly height: number
  readonly transparent: boolean
  readonly provider: string
  readonly operation: "generate" | "edit"
  readonly exported?: "failed" | "saved"
}
export type ImageResult = { readonly id: string; readonly label: string; readonly pending?: boolean; readonly image?: ImageOutput }

const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const dimension = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value > 0 && value <= 8192
const route = (provider: unknown) => provider === "gpt_image" ? "GPT Image · ChatGPT" : provider === "nano_banana" ? "Nano Banana · Antigravity" : undefined

function readImage(structured: unknown): ImageOutput | undefined {
  if (!record(structured) || !record(structured.image)) return undefined
  const image = structured.image
  if (!record(image.file) || !record(image.file.content)) return undefined
  const file = image.file
  const content = image.file.content
  const digest = content.digest
  if (content.type !== "managed" || typeof digest !== "string" || !/^[a-f0-9]{64}$/.test(digest) ||
    content.path !== `attachments/sha256/${digest.slice(0, 2)}/${digest}` || image.uri !== `ycoding-attachment://sha256/${digest}` ||
    typeof content.bytes !== "number" || !Number.isSafeInteger(content.bytes) || content.bytes < 1 || content.bytes > RemoteLimits.maxAttachmentBytes) return undefined
  const name = file.name
  if (typeof name !== "string" || name.length > 256 || name !== name.trim() || !/^[\p{L}\p{N}][\p{L}\p{N}\p{M} _().-]*\.(png|jpe?g|webp)$/iu.test(name)) return undefined
  const mime = /\.png$/i.test(name) ? "image/png" : /\.webp$/i.test(name) ? "image/webp" : "image/jpeg"
  const provider = route(image.provider)
  if (file.mime !== mime || !provider || (image.operation !== "generate" && image.operation !== "edit") ||
    typeof image.transparent !== "boolean" || (image.transparent && mime === "image/jpeg") || !dimension(image.width) || !dimension(image.height) ||
    image.width * image.height > 16_777_216 || (structured.export !== undefined && structured.export !== "saved" && structured.export !== "failed")) return undefined
  return { uri: `ycoding-attachment://sha256/${digest}`, name, mime, digest, bytes: content.bytes, width: image.width, height: image.height,
    provider, operation: image.operation, transparent: image.transparent, exported: structured.export }
}

function failure(error = "") {
  if (/interrupt|timeout|timed out|stalled|unknown effect|effect is unknown/i.test(error)) return "Image request interrupted. Check the Session before trying again."
  if (/cancel|abort/i.test(error)) return "Image cancelled"
  if (/quota|rate[ _-]limit/i.test(error)) return "Image quota or rate limit reached"
  if (/subscription|entitlement/i.test(error)) return "Image generation isn’t available on this subscription"
  if (/authenticat|sign[ -]?in|expired/i.test(error)) return "Image provider sign-in required"
  if (/denied|refus|permission|policy/i.test(error)) return "Image request refused"
  if (/invalid|malformed|corrupt/i.test(error)) return "Invalid image request or response"
  return "Image request failed"
}

function result(id: string, status: string, input: unknown, structured: unknown, error?: string): ImageResult {
  const operation = record(input) ? input.operation : undefined
  if (status === "running" || status === "streaming") {
    const provider = record(input) ? route(input.provider) : undefined
    const action = operation === "edit" ? "Editing image" : operation === "save" ? "Saving image" : "Creating image"
    return { id, label: provider ? `${action} · ${provider}` : action, pending: true }
  }
  if (status === "failed" || status === "error") return { id, label: failure(error) }
  if (operation === "save" && status === "completed" && record(structured) && structured.export === "saved" && structured.image === undefined && structured.error === undefined && error === undefined)
    return { id, label: "Original image saved" }
  const image = status === "completed" ? readImage(structured) : undefined
  if (!image) return { id, label: "Image result unavailable" }
  return { id, label: `${image.operation === "edit" ? "Edited" : "Generated"} image: ${image.name}`, image }
}

export function imageResults(part: Tool): readonly ImageResult[] {
  if (part.name === "image_gen") {
    if (part.providerExecuted !== false && part.status !== "streaming" && part.status !== "running") return [{ id: part.callID, label: "Image result unavailable" }]
    return [result(part.callID, part.status, part.input, part.structured, part.error)]
  }
  if (part.name !== "execute" || !Array.isArray(part.structured?.toolCalls)) return []
  const seen = new Set<string>()
  return part.structured.toolCalls.flatMap((call: unknown, index): ImageResult[] => {
    if (!record(call) || call.name !== "image_gen") return []
    const id = typeof call.id === "string" && call.id ? call.id : `unavailable:${index}`
    if (seen.has(id)) return []
    seen.add(id)
    if (call.status === "running" && part.status === "running") return [result(id, call.status, call.input, undefined)]
    if (part.providerExecuted !== false || !ToolInvocation.isSettled(call) || !call.id || !["image_gen", "tools.image_gen"].includes(call.tool))
      return [{ id, label: "Image result unavailable" }]
    return [result(id, call.status, call.input, call.structured, call.status === "error" ? part.error : undefined)]
  })
}
