import { identifyPreviewClient, streamRequest, type PreviewClient } from "./pwa/artifact-stream"
import { isAlertTitle, quotaKey } from "@ycoding-ai/remote"
import { CACHE_NAME, CACHE_PREFIX, OFFLINE_FALLBACK_URL, PRECACHE_URLS, isRemotePath, offlineDocument, shouldCacheStaticAsset, shouldHandleNavigation } from "./pwa/offline"
import { alertCopy, alertTag, isAlertDeviceID, overflowCopy, quotaCopy, readQuota, sessionURL, systemAlertCopy, usageURL } from "./remote/alert"
import { REMOTE_ROOT } from "./routes"
import { ACTIVATE_UPDATE } from "./pwa/update-protocol"

declare const __YCODING_BUILD__: string

/**
 * Static shell service worker.
 *
 * It caches the explicitly listed public shell files plus the built bundle under
 * `/assets`, and it never intercepts API, authentication, or socket traffic.
 * There is no background queue: offline requests either resolve from the cache,
 * fall back to the offline screen, or fail. A first install takes control at once;
 * a newer build waits until a page the reader acts in asks it to take over.
 */

const scope = globalThis as unknown as {
  addEventListener: {
    (type: "install" | "activate", listener: (event: { waitUntil: (promise: Promise<unknown>) => void }) => void): void
    (type: "fetch", listener: (event: FetchEvent) => void): void
    (type: "message", listener: (event: { data: unknown; waitUntil: (promise: Promise<unknown>) => void; ports: readonly MessagePort[]; source: { id?: string; postMessage: (message: unknown) => void } | null }) => void): void
    (type: "push", listener: (event: { data?: { json: () => unknown }; waitUntil: (promise: Promise<unknown>) => void }) => void): void
    (type: "notificationclick", listener: (event: { notification: { data?: unknown; close: () => void }; waitUntil: (promise: Promise<unknown>) => void }) => void): void
    (type: "pushsubscriptionchange", listener: (event: { newSubscription?: { endpoint: string; getKey: (name: "p256dh" | "auth") => ArrayBuffer | null };
      oldSubscription?: { endpoint: string }; waitUntil: (promise: Promise<unknown>) => void }) => void): void
  }
  skipWaiting: () => Promise<void>
  clients: { get: (id: string) => Promise<PreviewClient | undefined>; claim: () => void; matchAll: (options: { type: "window"; includeUncontrolled: true }) => Promise<readonly {
    url: string; visibilityState: string; focused: boolean; focus: () => Promise<unknown>; postMessage: (message: unknown) => void }[]>;
    openWindow: (url: string) => Promise<unknown> }
  registration: { showNotification: (title: string, options: Record<string, unknown>) => Promise<void>;
    pushManager: { subscribe: (options: { userVisibleOnly: true; applicationServerKey: Uint8Array<ArrayBuffer> }) => Promise<{
      endpoint: string; getKey: (name: "p256dh" | "auth") => ArrayBuffer | null }> } }
  location: { origin: string }
}

scope.addEventListener("install", (
  event: { waitUntil: (promise: Promise<unknown>) => void },
) => {
  if (!import.meta.env?.DEV) event.waitUntil(precacheShell())
})

scope.addEventListener("message", (event) => {
  identifyPreviewClient(event)
  if (isRecord(event.data) && event.data.type === ACTIVATE_UPDATE) event.waitUntil(scope.skipWaiting())
  if (isRecord(event.data) && event.data.type === "ycoding:build") event.source?.postMessage({ type: "ycoding:build", build: __YCODING_BUILD__ })
})

scope.addEventListener("activate", (event: { waitUntil: (promise: Promise<unknown>) => void }) => {
  event.waitUntil(
    caches
      .keys()
      .then((names) => Promise.all(names.filter((name) => name.startsWith(CACHE_PREFIX) && name !== CACHE_NAME).map((name) => caches.delete(name))))
      .then(() => scope.clients.claim()),
  )
})

scope.addEventListener("fetch", (event: FetchEvent) => {
  const request = event.request
  const artifact = streamRequest(request, scope.location.origin, scope.clients)
  if (artifact) return event.respondWith(artifact)
  if (import.meta.env?.DEV) return
  if (shouldHandleNavigation({ url: request.url, method: request.method, mode: request.mode }, scope.location.origin)) {
    event.respondWith(navigationResponse(request))
    return
  }
  if (shouldCacheStaticAsset({ url: request.url, method: request.method, mode: request.mode, destination: request.destination }, scope.location.origin)) {
    event.respondWith(cacheFirst(request))
  }
})

async function ownsAlertDevice(deviceID: string): Promise<boolean> {
  const response = await fetch(`/api/devices/${encodeURIComponent(deviceID)}/ownership`, {
    method: "GET", credentials: "same-origin", cache: "no-store", redirect: "error", signal: AbortSignal.timeout(2000),
  })
  return response.status === 204
}

scope.addEventListener("push", (event: { data?: { json: () => unknown }; waitUntil: (promise: Promise<unknown>) => void }) => {
  event.waitUntil((async () => {
    const payload = await Promise.resolve().then(() => event.data?.json()).catch(() => undefined)
    const { fields, relayProtocol } = readNotificationData(payload)
    const alert = pushAlert(fields)
    const { tag, data } = alert.options
    const device = fields.deviceID
    const authorized = tag !== "ycoding-update" && isAlertDeviceID(device) ? () => ownsAlertDevice(device).catch(() => false) : undefined
    const copy = await systemAlertCopy(alert.title, String(alert.options.body), authorized)
    await scope.registration.showNotification(copy.title, {
      ...alert.options, body: copy.body,
      ...(typeof tag === "string" ? { tag: alertTag(tag, relayProtocol) } : {}),
      ...(relayProtocol === 5 ? { data: { ...(isRecord(data) ? data : {}), relayProtocol } } : {}),
      icon: "/icons/icon-256.png", badge: "/icons/icon-256.png",
    })
  })())
})

scope.addEventListener("notificationclick", (event: { notification: { data?: unknown; close: () => void }; waitUntil: (promise: Promise<unknown>) => void }) => {
  event.notification.close()
  event.waitUntil((async () => {
    const { fields: data } = readNotificationData(event.notification.data)
    const clients = await scope.clients.matchAll({ type: "window", includeUncontrolled: true })
    const current = clients.find((client) => {
      const url = new URL(client.url)
      return url.origin === scope.location.origin && isRemotePath(url.pathname)
    })
    if (data.quota === true && isAlertDeviceID(data.deviceID) && Object.keys(data).length === 2) {
      const delivered = current !== undefined && await current.focus().then(() => {
        current.postMessage({ type: "ycoding:open-usage", deviceID: data.deviceID })
        return true
      }).catch(() => false)
      if (!delivered) await scope.clients.openWindow(usageURL(data.deviceID))
      return
    }
    if (!isSessionID(data.sessionID)) {
      if (current && await current.focus().then(() => true, () => false)) return
      await scope.clients.openWindow(REMOTE_ROOT)
      return
    }
    const deviceID = isAlertDeviceID(data.deviceID) ? data.deviceID : undefined
    const noticeID = deviceID !== undefined && isNoticeID(data.noticeID) ? data.noticeID : undefined
    if (current) {
      const delivered = await current.focus().then(() => {
        current.postMessage({ type: "ycoding:open-session", sessionID: data.sessionID,
          ...(deviceID === undefined ? {} : { deviceID }), ...(noticeID === undefined ? {} : { noticeID }) })
        return true
      }).catch(() => false)
      if (delivered) return
    }
    await scope.clients.openWindow(sessionURL(data.sessionID, deviceID, noticeID))
  })())
})

scope.addEventListener("pushsubscriptionchange", (event: { newSubscription?: { endpoint: string; getKey: (name: "p256dh" | "auth") => ArrayBuffer | null };
  oldSubscription?: { endpoint: string }; waitUntil: (promise: Promise<unknown>) => void }) => {
  event.waitUntil((async () => {
    const renewed = await (async () => {
      const replaces = event.oldSubscription?.endpoint
      if (replaces === undefined) return false
      const key: unknown = event.newSubscription ? undefined
        : await fetch("/api/push/key", { credentials: "same-origin" }).then((response) => response.ok ? response.json() : undefined)
      const applicationServerKey = isRecord(key) && typeof key.publicKey === "string" ? decodeKey(key.publicKey) : undefined
      const subscription = event.newSubscription ??
        (applicationServerKey ? await scope.registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey }) : undefined)
      const p256dh = subscription?.getKey("p256dh")
      const auth = subscription?.getKey("auth")
      if (!subscription || !p256dh || !auth) return false
      const response = await fetch("/api/push/subscriptions", { method: "POST", credentials: "same-origin",
        headers: { "content-type": "application/json" }, body: JSON.stringify({ endpoint: subscription.endpoint,
          keys: { p256dh: encodeKey(new Uint8Array(p256dh)), auth: encodeKey(new Uint8Array(auth)) }, replaces }) })
      return response.ok
    })().catch(() => false)
    if (renewed) return
    const copy = await systemAlertCopy("YCoding — alerts paused", "Push alerts to this device stopped. Open YCoding to turn them back on.")
    await scope.registration.showNotification(copy.title, { body: copy.body,
      tag: "ycoding-push-renewal", icon: "/icons/icon-256.png", badge: "/icons/icon-256.png" }).catch(() => undefined)
  })())
})

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function readNotificationData(value: unknown): { fields: Record<string, unknown>; relayProtocol?: 5 } {
  if (!isRecord(value)) return { fields: {} }
  const { relayProtocol, ...fields } = value
  if (relayProtocol === 5) return { fields, relayProtocol }
  return { fields: relayProtocol === undefined || relayProtocol === 4 ? fields : {} }
}

function isSessionID(value: unknown): value is string {
  return typeof value === "string" && value.length <= 128 && /^ses[A-Za-z0-9_-]+$/.test(value)
}

function pushAlert(value: unknown): { readonly title: string; readonly options: Record<string, unknown> } {
  if (isRecord(value) && value.category === "test" && Object.keys(value).length === 1)
    return { title: "YCoding — test alert", options: { body: "Push alerts reach this device." } }
  if (isRecord(value) && value.category === "machine-offline" && isAlertDeviceID(value.deviceID) &&
    typeof value.offlineAt === "number" && Number.isSafeInteger(value.offlineAt) && value.offlineAt > 0)
    return { title: "YCoding — machine offline", options: { body: "The connected machine stopped reporting.", tag: `ycoding-${value.deviceID}-offline-${value.offlineAt}` } }
  if (isRecord(value) && value.category === "quota-pace" && isAlertDeviceID(value.deviceID)) {
    const quota = readQuota(value, ["category", "deviceID"])
    if (quota !== undefined) return { title: quotaCopy(quota.milestone).title, options: { body: quotaCopy(quota.milestone).body,
      tag: `ycoding-${value.deviceID}-quota-${quotaKey(quota)}`, data: { quota: true, deviceID: value.deviceID } } }
  }
  if (isRecord(value) && (value.category === "approval-requested" || value.category === "agent-completed") && isAlertDeviceID(value.deviceID) &&
    typeof value.overflow === "number" && Number.isSafeInteger(value.overflow) && value.overflow > 0 && Object.keys(value).length === 3)
    return { title: overflowCopy(value.category, value.overflow).title, options: { body: overflowCopy(value.category, value.overflow).body,
      tag: `ycoding-${value.deviceID}-overflow-${value.category}`, renotify: true } }
  if (!isRecord(value) || (value.category !== "approval-requested" && value.category !== "agent-completed") || !isSessionID(value.sessionID) ||
    !isAlertDeviceID(value.deviceID) || (value.noticeID !== undefined && !isNoticeID(value.noticeID)))
    return { title: "YCoding — update", options: { body: "Open YCoding to check your work.", tag: "ycoding-update" } }
  const title = isAlertTitle(value.title) ? value.title : undefined
  const need = value.need === "permission" || value.need === "question" || value.need === "review" || value.need === "failed" || value.need === "blocked" || value.need === "lost" ? value.need : undefined
  const copy = alertCopy(value.category, { ...(title === undefined ? {} : { title }), ...(need === undefined ? {} : { need }) })
  return { title: copy.title, options: {
    body: copy.body,
    tag: value.noticeID === undefined ? `ycoding-${value.sessionID}-${value.category}` : `ycoding-${value.deviceID}-${value.noticeID}`,
    ...(value.repeat === true ? { renotify: true } : {}),
    data: { sessionID: value.sessionID, deviceID: value.deviceID, ...(value.noticeID === undefined ? {} : { noticeID: value.noticeID }) },
  } }
}

function isNoticeID(value: unknown): value is string {
  return typeof value === "string" && /^ntc_[1-9][0-9]{0,14}$/.test(value)
}

function decodeKey(value: string): Uint8Array<ArrayBuffer> | undefined {
  if (!/^[A-Za-z0-9_-]+$/.test(value)) return undefined
  try {
    const decoded = atob(value.replaceAll("-", "+").replaceAll("_", "/").padEnd(Math.ceil(value.length / 4) * 4, "="))
    const bytes = new Uint8Array(decoded.length)
    for (let index = 0; index < decoded.length; index += 1) bytes[index] = decoded.charCodeAt(index)
    return bytes.length === 65 && bytes[0] === 4 ? bytes : undefined
  } catch { return undefined }
}

function encodeKey(value: Uint8Array): string {
  let binary = ""
  for (const byte of value) binary += String.fromCharCode(byte)
  return btoa(binary).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "")
}

async function precacheShell(): Promise<void> {
  const cache = await caches.open(CACHE_NAME)
  await cache.addAll([...PRECACHE_URLS])
  const html = await (await cache.match("/"))?.text()
  const assets = [...(html ?? "").matchAll(/(?:src|href)="(\/assets\/[^"]+)"/g)].flatMap((match) => match[1] ? [match[1]] : [])
  if (assets.length === 0) throw new Error("Built shell entry assets are missing")
  await cache.addAll(assets)
}

async function navigationResponse(request: Request): Promise<Response> {
  const pathname = new URL(request.url).pathname
  const remote = isRemotePath(pathname)
  const cacheKey = remote ? REMOTE_ROOT : "/"
  const response = await fetch(request).catch(() => undefined)
  if (response !== undefined) {
    if ((remote || pathname === "/") && response.ok && !response.redirected && /^text\/html(?:;|$)/i.test(response.headers.get("content-type") ?? ""))
      await caches.open(CACHE_NAME).then((cache) => cache.put(cacheKey, response.clone())).catch(() => undefined)
    return response
  }
  const cache = await caches.open(CACHE_NAME)
  const cached = (await cache.match(cacheKey, { ignoreSearch: true })) ?? (await cache.match(OFFLINE_FALLBACK_URL))
  return cached ? offlineDocument(cached) : new Response("Offline", { status: 503, headers: { "content-type": "text/plain" } })
}

async function cacheFirst(request: Request): Promise<Response> {
  const cache = await caches.open(CACHE_NAME)
  // Vite's Vary: Origin differs between install prefetches and module loads; this cache holds only public static assets.
  const cached = await cache.match(request, { ignoreSearch: true, ignoreVary: true })
  if (cached) return cached
  const response = await fetch(request)
  if (response.ok) await cache.put(request, response.clone())
  return response
}
