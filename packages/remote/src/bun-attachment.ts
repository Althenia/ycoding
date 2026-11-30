import { readFile } from "node:fs/promises"
import { createHash } from "node:crypto"
import { isAbsolute } from "node:path"
import type { WebSocketOptions } from "bun"
import { isSessionID } from "./index"
import { remoteWebSocketURL } from "./endpoint"
import { createRemoteTransport, type RemoteAsset } from "./transport"

export async function readRelayAttachment(
  profilePath: string,
  request: { sessionID: string; digest: string },
  signal: AbortSignal,
  backendURL?: string,
) {
  if (typeof Bun === "undefined") throw new Error("Remote attachment reads require the Bun client")
  if (!isAbsolute(profilePath)) throw new Error("Choose an absolute Remote attachment profile path")
  if (!isSessionID(request.sessionID) || request.sessionID.length > 128 || !/^[a-f0-9]{64}$/.test(request.digest))
    throw new Error("Invalid Remote attachment")
  const source = await readFile(profilePath, { encoding: "utf8", signal })
  let profile: Record<string, unknown>
  try {
    profile = JSON.parse(source)
    if (!profile || typeof profile !== "object" || Array.isArray(profile)) throw new Error()
  } catch {
    throw new Error("Invalid Remote attachment profile")
  }
  if (backendURL !== undefined && profile.backendURL !== backendURL) return undefined
  const origin = typeof profile.origin === "string" ? URL.parse(profile.origin) : null
  if (!origin) throw new Error("Invalid Remote attachment profile")
  const loopback = origin.protocol === "http:" && ["127.0.0.1", "[::1]"].includes(origin.hostname)
  if (
    origin.origin !== profile.origin ||
    (origin.protocol !== "https:" && !loopback) ||
    typeof profile.deviceID !== "string" ||
    !/^[A-Za-z0-9_-]{1,64}$/.test(profile.deviceID) ||
    typeof profile.sessionToken !== "string" ||
    !/^[A-Za-z0-9_-]{43}$/.test(profile.sessionToken)
  )
    throw new Error("Invalid Remote attachment profile")
  const deviceID = profile.deviceID
  const headers = { Origin: origin.origin, Cookie: `yc_session=${profile.sessionToken}` }
  const socket = (url: string, protocol?: string) => {
    if (new URL(url).origin !== origin.origin.replace(/^http/, "ws")) throw new Error("Invalid relay origin")
    const Socket = WebSocket as typeof WebSocket & { new (url: string, options: WebSocketOptions): WebSocket }
    return new Socket(url, { headers, protocols: protocol ? [protocol] : [] })
  }
  const ready = Promise.withResolvers<void>()
  const lifetime = AbortSignal.any([signal, AbortSignal.timeout(120_000)])
  lifetime.throwIfAborted()
  const abort = () => ready.reject(new Error("Remote attachment cancelled"))
  lifetime.addEventListener("abort", abort, { once: true })
  const transport = createRemoteTransport({
    url: remoteWebSocketURL(origin.origin, deviceID),
    revision: () => deviceID,
    admit: () => false,
    createSocket: socket,
    createAttachmentSocket: socket,
    handlers: {
      onStatus(status) {
        if (status.kind === "open") ready.resolve()
        if (status.kind === "closed") ready.reject(new Error("Remote attachment connection closed"))
      },
    },
  })
  try {
    try {
      transport.connect()
    } catch (error) {
      ready.reject(error)
    }
    await ready.promise
    const result = await transport.request("session.attachment.read", {
      sessionID: request.sessionID,
      input: { digest: request.digest },
      moqAttachment: { deviceID },
      signal: lifetime,
      timeoutMs: 120_000,
    })
    if (result.status !== "ok") throw new Error("Remote attachment read did not complete")
    const asset = result.value as RemoteAsset
    try {
      if (createHash("sha256").update(asset.data).digest("hex") !== request.digest)
        throw new Error("Remote attachment digest mismatch")
      return { data: Buffer.from(asset.data).toString("base64"), bytes: asset.data.length, mime: asset.mime }
    } finally {
      asset.release()
    }
  } finally {
    lifetime.removeEventListener("abort", abort)
    transport.close()
  }
}
