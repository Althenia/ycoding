import { isRemoteDocumentPath } from "../routes"

export const CACHE_PREFIX = "ycoding-web-shell-"
export const CACHE_NAME = "ycoding-web-shell-v5"
export const OFFLINE_FALLBACK_URL = "/offline.html"

export function isRemotePath(pathname: string) {
  return isRemoteDocumentPath(pathname)
}

export function offlineDocument(cached: Response): Response {
  const headers = new Headers(cached.headers)
  const policy = headers.get("Permissions-Policy") ?? "camera=(), geolocation=()"
  const directives = policy.split(",").map((directive) => directive.trim())
  const deniesMic = directives.map((directive) => /^microphone\s*=/.test(directive) ? "microphone=()" : directive)
  if (!deniesMic.includes("microphone=()")) deniesMic.unshift("microphone=()")
  headers.set("Permissions-Policy", deniesMic.join(", "))
  return new Response(cached.body, { status: cached.status, statusText: cached.statusText, headers })
}

/**
 * Explicit static public shell assets. Nothing here is user-, session-, or
 * provider-derived, and every entry is a same-origin path served from the web
 * application's public directory.
 */
export const PRECACHE_URLS = [
  "/",
  "/manifest.webmanifest",
  OFFLINE_FALLBACK_URL,
  "/robots.txt",
  "/brand/ycoding-mark.svg",
  "/icons/icon-192.png",
  "/icons/icon-256.png",
  "/icons/icon-512.png",
] as const

/**
 * Request paths the service worker never intercepts, caches, or replays.
 * API, authentication, socket, and discovery traffic always reaches the network.
 */
export const BLOCKED_PATH_PREFIXES = ["/api", "/auth", "/ws", "/moq", "/oauth", "/.well-known"] as const

export type CacheableRequest = {
  readonly url: string
  readonly method: string
  readonly destination?: string
  readonly mode?: string
}

export function isBlockedPath(pathname: string): boolean {
  const normalized = pathname.startsWith("/") ? pathname : `/${pathname}`
  return BLOCKED_PATH_PREFIXES.some(
    (prefix) => normalized === prefix || normalized.startsWith(`${prefix}/`),
  )
}

function isPrecachedShellUrl(pathname: string): boolean {
  return (PRECACHE_URLS as readonly string[]).includes(pathname)
}

/** True only for same-origin static shell assets: the built bundle and precached public files. */
export function shouldCacheStaticAsset(request: CacheableRequest, origin: string): boolean {
  if (!isCacheableGet(request)) return false
  const url = parseUrl(request.url)
  if (!url || url.origin !== origin) return false
  if (isBlockedPath(url.pathname)) return false
  if (request.mode === "navigate" || request.destination === "document") return false
  if (isPrecachedShellUrl(url.pathname)) return true
  return url.pathname.startsWith("/assets/")
}

/**
 * True for same-origin application route navigations that may fall back to the
 * cached shell. Navigations to files such as `/llms.txt` or `/docs/usage.md` stay
 * on the network, because a handled navigation response replaces the cached shell.
 */
export function shouldHandleNavigation(request: CacheableRequest, origin: string): boolean {
  if (!isCacheableGet(request)) return false
  if (request.mode !== "navigate") return false
  const url = parseUrl(request.url)
  return url !== undefined && url.origin === origin && !isBlockedPath(url.pathname) && !/\.[^/]+$/.test(url.pathname)
}

function isCacheableGet(request: CacheableRequest): boolean {
  return request.method.toUpperCase() === "GET"
}

function parseUrl(value: string): URL | undefined {
  try {
    return new URL(value)
  } catch {
    return undefined
  }
}
