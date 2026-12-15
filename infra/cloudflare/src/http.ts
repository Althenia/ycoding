/**
 * HTTP primitives for the relay worker: cookie handling, origin and CSRF guards,
 * per-isolate request rate limiting, and bounded JSON responses.
 *
 * Browser-visible rules:
 * - Read-only `GET` routes require no `Origin`; browsers usually omit it.
 * - Mutating cookie-authenticated routes require an exact same-origin `Origin`,
 *   and additionally reject an explicit `Sec-Fetch-Site: cross-site` request.
 * - WebSocket upgrades require an exact same-origin `Origin` (client) or a bearer
 *   credential (agent).
 */

import type { RemoteErrorCode } from "../../../apps/shared/src/remote/index"

/**
 * Security headers applied to every response this worker generates or delegates.
 * Connect-src/frame policy for the SPA belongs to the web lane's asset headers.
 */
const securityHeaders: ReadonlyArray<readonly [string, string]> = [
  ["x-content-type-options", "nosniff"],
  ["referrer-policy", "strict-origin-when-cross-origin"],
  ["x-frame-options", "DENY"],
  ["cross-origin-opener-policy", "same-origin"],
  ["strict-transport-security", "max-age=31536000; includeSubDomains"],
]

const documentVary = ["origin", "sec-fetch-site", "sec-fetch-mode", "sec-fetch-dest"]

/** Fills missing security headers and caps permissions to the worker's policy. */
export function withSecurityHeaders(
  response: Response,
  context: { readonly remoteShell?: boolean; readonly microphoneOrigin?: string } = {},
): Response {
  const headers = new Headers(response.headers)
  for (const [name, value] of securityHeaders) if (!headers.has(name)) headers.set(name, value)
  if (context.remoteShell) {
    const existing = headers.get("vary")?.toLowerCase().split(/\s*,\s*/) ?? []
    if (!existing.includes("*")) {
      for (const name of documentVary) if (!existing.includes(name)) headers.append("vary", name)
    }
  }
  const upstream = headers.get("permissions-policy")
  if (response.status !== 304 || context.microphoneOrigin === undefined || upstream !== null) {
    const microphoneOrigin = response.status === 200 ? context.microphoneOrigin : undefined
    headers.set("permissions-policy", permissionsPolicy(upstream, microphoneOrigin))
  }
  return new Response(response.body, { status: response.status, statusText: response.statusText, headers })
}

function permissionsPolicy(upstream: string | null, microphoneOrigin: string | undefined): string {
  const directives = (upstream?.match(/(?:[^,"]|"(?:[^"\\]|\\.)*")+/g) ?? []).map((directive) => directive.trim())
  const microphone = directives.filter((directive) => /^microphone\b\s*(?:[=;]|$)/.test(directive))
  const allowMicrophone = microphoneOrigin !== undefined && microphone.every((directive) => {
    const allowlist = /^microphone\s*=\s*(\*|\(((?:[^)"]|"(?:[^"\\]|\\.)*")*)\))/.exec(directive)
    if (allowlist?.[1] === "*") return true
    const origins: readonly string[] = allowlist?.[2]?.match(/"(?:[^"\\]|\\.)*"|[^ "]+/g) ?? []
    return origins.includes("self") || origins.includes(JSON.stringify(microphoneOrigin))
  })
  const other = directives.filter((directive) => !/^(?:camera|microphone|geolocation)\b\s*(?:[=;]|$)/.test(directive))
  return ["camera=()", allowMicrophone ? "microphone=(self)" : "microphone=()", "geolocation=()", ...other].join(", ")
}

export function readCookie(header: string | null, name: string): string | undefined {
  if (header === null) return undefined
  for (const part of header.split(";")) {
    const separator = part.indexOf("=")
    if (separator === -1) continue
    if (part.slice(0, separator).trim() !== name) continue
    const value = part.slice(separator + 1).trim()
    return value.length === 0 ? undefined : value
  }
  return undefined
}

export function setCookie(name: string, value: string, options: { readonly maxAgeSeconds: number; readonly path: string }): string {
  return `${name}=${value}; Path=${options.path}; Max-Age=${options.maxAgeSeconds}; HttpOnly; Secure; SameSite=Lax`
}

export function clearCookie(name: string, path: string): string {
  return `${name}=; Path=${path}; Max-Age=0; HttpOnly; Secure; SameSite=Lax`
}

/** Exact same-origin check. A missing `Origin` never counts as same-origin. */
export function isSameOrigin(request: Request): boolean {
  const origin = request.headers.get("origin")
  if (origin === null) return false
  try {
    const originURL = new URL(origin)
    const requestURL = new URL(request.url)
    return originURL.protocol === requestURL.protocol && originURL.host === requestURL.host
  } catch {
    return false
  }
}

/** Browsers set this on cross-site requests and JavaScript cannot forge it. */
export function isCrossSiteRequest(request: Request): boolean {
  return request.headers.get("sec-fetch-site") === "cross-site"
}

export function clientAddress(request: Request): string {
  return request.headers.get("cf-connecting-ip") ?? request.headers.get("x-forwarded-for") ?? "unknown"
}

export type RateLimiter = { readonly take: (key: string) => boolean; readonly check: (key: string) => boolean }

export function createRateLimiter(options: {
  readonly limit: number
  readonly windowMs: number
  readonly maxKeys?: number
  readonly now?: () => number
}): RateLimiter {
  const now = options.now ?? Date.now
  const maxKeys = options.maxKeys ?? 1024
  const windows = new Map<string, { windowStart: number; count: number }>()
  return {
    take: (key) => {
      const current = now()
      const window = windows.get(key)
      if (!window || current - window.windowStart >= options.windowMs) {
        windows.delete(key)
        windows.set(key, { windowStart: current, count: 1 })
        while (windows.size > maxKeys) {
          const oldest = windows.keys().next()
          if (oldest.done) break
          windows.delete(oldest.value)
        }
        return true
      }
      window.count += 1
      return window.count <= options.limit
    },
    check: (key) => {
      const window = windows.get(key)
      return !window || now() - window.windowStart >= options.windowMs || window.count < options.limit
    },
  }
}

export function jsonResponse(body: unknown, options: { readonly status?: number; readonly cookies?: readonly string[] } = {}): Response {
  const headers = new Headers({ "content-type": "application/json; charset=utf-8", "cache-control": "no-store" })
  for (const cookie of options.cookies ?? []) headers.append("set-cookie", cookie)
  return withSecurityHeaders(new Response(JSON.stringify(body), { status: options.status ?? 200, headers }))
}

export function apiError(
  status: number,
  code: RemoteErrorCode,
  message: string,
  cookies: readonly string[] = [],
): Response {
  return jsonResponse({ error: { code, message } }, { status, cookies })
}

export function redirectResponse(location: string, cookies: readonly string[]): Response {
  const headers = new Headers({ location, "cache-control": "no-store" })
  for (const cookie of cookies) headers.append("set-cookie", cookie)
  return withSecurityHeaders(new Response(null, { status: 302, headers }))
}

const maxJsonBodyChars = 8192

/** Reads a bounded JSON body. Oversized or malformed bodies return `undefined`. */
export async function readJsonBody(request: Request): Promise<unknown> {
  const declared = Number(request.headers.get("content-length") ?? "0")
  if (Number.isFinite(declared) && declared > maxJsonBodyChars) return undefined
  const text = await request.text()
  if (text.length === 0 || text.length > maxJsonBodyChars) return undefined
  try {
    return JSON.parse(text)
  } catch {
    return undefined
  }
}

export function isWebSocketUpgrade(request: Request): boolean {
  return request.headers.get("upgrade")?.toLowerCase() === "websocket"
}

export async function readBoundedText(body: ReadableStream<Uint8Array> | null, maxBytes: number): Promise<string | undefined> {
  if (body === null) return ""
  const reader = body.getReader()
  const decoder = new TextDecoder()
  let text = ""
  let total = 0
  for (;;) {
    const chunk = await reader.read()
    if (chunk.done) return text + decoder.decode()
    total += chunk.value.byteLength
    if (total > maxBytes) {
      await reader.cancel().catch(() => undefined)
      return undefined
    }
    text += decoder.decode(chunk.value, { stream: true })
  }
}
