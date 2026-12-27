import type { PushKeys } from "@ycoding-ai/remote"
import { isInstalledApp } from "../pwa/installed"
import { createPushHttp } from "./http"
import { externalKinds, pushFilterWire, pushProjectChoices, readFilter, type PushCoordinationFilter } from "./coordination"
import type { PushChoices } from "./preferences"

export type PushStatus = "unsupported" | "unavailable" | "blocked" | "off" | "needs-setup" | "on" | "error"

export function pushStatusView(status: PushStatus) {
  switch (status) {
    case "unsupported": return { label: "Unsupported", detail: "Use a secure browser with Push support. On iPhone or iPad, install YCoding to your Home Screen.", disabled: true, pressed: false }
    case "unavailable": return { label: "Not enabled", detail: "This server has not enabled Web Push.", disabled: true, pressed: false }
    case "blocked": return { label: "Blocked", detail: "Allow notifications for this site in your browser settings.", disabled: true, pressed: false }
    case "on": return { label: "Turn off", detail: "Push is registered on this device for the System alerts chosen above.", disabled: false, pressed: true }
    case "needs-setup": return { label: "Re-enable", detail: "Push is off because this device has no active subscription. Re-enable alerts to this device.", disabled: false, pressed: false }
    case "error": return { label: "Retry setup", detail: "Push setup did not complete. Try again.", disabled: false, pressed: false }
    case "off": return { label: "Turn on", detail: "Turn on to receive the System alerts chosen above on this device when YCoding is closed.", disabled: false, pressed: false }
  }
  throw new Error("Unknown push state")
}

type Subscription = { readonly endpoint: string; getKey: (name: "p256dh" | "auth") => ArrayBuffer | null; unsubscribe: () => Promise<boolean>;
  readonly options?: { readonly applicationServerKey: ArrayBuffer | null } }
type Registration = { readonly pushManager: { getSubscription: () => Promise<Subscription | null>;
  subscribe: (options: { readonly userVisibleOnly: true; readonly applicationServerKey: Uint8Array<ArrayBuffer> }) => Promise<Subscription> } }

type PushHttp = Pick<ReturnType<typeof createPushHttp>, "key" | "subscribe" | "remove">
type CoordinationFilter = () => PushCoordinationFilter | undefined
const storedFilter: CoordinationFilter = () => pushFilterWire(readFilter())

export type PushPlatform = {
  readonly secure: boolean
  readonly supported: boolean
  readonly installed: boolean
  readonly permission: () => NotificationPermission
  readonly requestPermission: () => Promise<NotificationPermission>
  readonly registration: () => Promise<Registration>
}

export function notificationPermission() {
  return typeof Notification === "undefined" ? undefined : Notification.permission
}

export function onNotificationReturn(update: (current: NotificationPermission | undefined) => void) {
  const check = (event: Event) => {
    if (event.type === "visibilitychange" && document.hidden) return
    update(notificationPermission())
  }
  window.addEventListener("focus", check)
  document.addEventListener("visibilitychange", check)
  return () => {
    window.removeEventListener("focus", check)
    document.removeEventListener("visibilitychange", check)
  }
}

export function browserPushPlatform(): PushPlatform {
  const iOS = /iPhone|iPad|iPod/.test(navigator.userAgent)
  return { secure: window.isSecureContext, supported: "serviceWorker" in navigator && "PushManager" in window && "Notification" in window,
    installed: !iOS || isInstalledApp(),
    permission: () => Notification.permission,
    requestPermission: () => Notification.requestPermission(),
    registration: () => navigator.serviceWorker.ready,
  }
}

export function pushSupport(platform: PushPlatform): PushStatus {
  if (!platform.secure || !platform.supported || !platform.installed) return "unsupported"
  if (platform.permission() === "denied") return "blocked"
  return "off"
}

export async function syncPushState(platform: PushPlatform, http: PushHttp, categories?: () => PushChoices, filter: CoordinationFilter = storedFilter): Promise<PushStatus> {
  const support = pushSupport(platform)
  if (support !== "off") return support
  const key = await http.key()
  if (!key.ok) return key.status === 503 ? "unavailable" : "error"
  const applicationServerKey = decodeKey(key.value.publicKey)
  if (applicationServerKey === undefined) return "unavailable"
  try {
    const manager = (await platform.registration()).pushManager
    const existing = await manager.getSubscription()
    if (!existing) return platform.permission() === "granted" ? "needs-setup" : "off"
    const madeFor = existing.options?.applicationServerKey
    const stale = madeFor !== undefined && madeFor !== null && !sameBytes(new Uint8Array(madeFor), applicationServerKey)
    if (!categories) return stale ? "needs-setup" : "on"
    if (stale) await existing.unsubscribe()
    const current = stale ? await manager.subscribe({ userVisibleOnly: true, applicationServerKey }) : existing
    const input = subscriptionInput(current)
    if (!input) return "error"
    const registered = await register(http, input, categories, filter)
    if (!registered.ok) return "error"
    if (stale) await serialized(() => http.remove(existing.endpoint))
    return "on"
  } catch {
    return "error"
  }
}

function subscriptionInput(subscription: Subscription): { readonly endpoint: string; readonly keys: PushKeys } | undefined {
  const p256dh = subscription.getKey("p256dh")
  const auth = subscription.getKey("auth")
  if (!p256dh || !auth) return undefined
  return { endpoint: subscription.endpoint, keys: { p256dh: encodeKey(new Uint8Array(p256dh)), auth: encodeKey(new Uint8Array(auth)) } }
}

let relayWrites: Promise<unknown> = Promise.resolve()

function serialized<Value>(write: () => Promise<Value>): Promise<Value> {
  const next = relayWrites.then(write, write)
  relayWrites = next.catch(() => undefined)
  return next
}

function register(http: PushHttp, input: { readonly endpoint: string; readonly keys: PushKeys }, categories: () => PushChoices, filter: CoordinationFilter) {
  return serialized(async () => {
    const choices = pushProjectChoices()
    const key = choices === undefined ? undefined : await http.key()
    if (key !== undefined && !key.ok) return key
    const kept = key?.value.projectFilters === true
    const selected = choices === undefined || kept ? filter() : choices.widest
    const { only, ...channels } = categories()
    const restrict = (current: Pick<PushCoordinationFilter, "categories">) =>
      (current.categories ?? externalKinds).filter(kind => kind === "completion" || (kind === "failure") === (only === "failure"))
    const coordinationFilter = only === undefined ? selected : { scope: "all" as const, ...selected, categories: restrict(selected ?? {}) }
    const projects = kept ? choices?.projects : undefined
    const projectFilters = only === undefined ? projects : projects?.map(project => ({ ...project, categories: restrict(project) }))
    return http.subscribe({ ...input, categories: channels, ...(coordinationFilter === undefined ? {} : { coordinationFilter }), ...(projectFilters === undefined ? {} : { projectFilters }) })
  })
}

function sameBytes(left: Uint8Array, right: Uint8Array): boolean {
  return left.length === right.length && left.every((value, index) => value === right[index])
}

export async function enablePush(platform: PushPlatform, http: PushHttp, categories: () => PushChoices, filter: CoordinationFilter = storedFilter): Promise<{ status: PushStatus; message?: string }> {
  const support = pushSupport(platform)
  if (support !== "off") return { status: support }
  const permission = await platform.requestPermission()
  if (permission !== "granted") return { status: permission === "denied" ? "blocked" : "off" }
  const key = await http.key()
  if (!key.ok) return { status: key.status === 503 ? "unavailable" : "error", message: key.message }
  const applicationServerKey = decodeKey(key.value.publicKey)
  if (applicationServerKey === undefined) return { status: "unavailable", message: "The server push key is invalid." }
  try {
    const manager = (await platform.registration()).pushManager
    const existing = await manager.getSubscription()
    const subscription = existing ?? await manager.subscribe({ userVisibleOnly: true, applicationServerKey })
    const input = subscriptionInput(subscription)
    if (!input) {
      if (!existing) await subscription.unsubscribe()
      return { status: "error", message: "The browser did not provide push keys." }
    }
    const registered = await register(http, input, categories, filter)
    if (!registered.ok) {
      if (!existing) await subscription.unsubscribe()
      return { status: "error", message: registered.message }
    }
    return { status: "on" }
  } catch (cause) {
    return { status: "error", message: cause instanceof Error ? cause.message : "This browser could not subscribe." }
  }
}

export async function savePushCategories(platform: PushPlatform, http: PushHttp, categories: () => PushChoices, filter: CoordinationFilter = storedFilter): Promise<{ status: PushStatus; message?: string }> {
  try {
    const subscription = pushSupport(platform) === "off" ? await (await platform.registration()).pushManager.getSubscription() : null
    if (!subscription) return { status: "off" }
    const input = subscriptionInput(subscription)
    if (!input) return { status: "error", message: "Saved on this device only. The browser did not provide push keys." }
    const registered = await register(http, input, categories, filter)
    if (!registered.ok) return { status: "error", message: `Saved on this device only. Closed-app alerts still use the previous choice: ${registered.message}` }
    return { status: "on" }
  } catch (cause) {
    return { status: "error", message: `Saved on this device only. Closed-app alerts still use the previous choice: ${cause instanceof Error ? cause.message : "the browser push state is unavailable"}` }
  }
}

export async function disablePush(platform: PushPlatform, http: PushHttp): Promise<{ status: PushStatus; message?: string }> {
  try {
    const subscription = await (await platform.registration()).pushManager.getSubscription()
    if (!subscription) return { status: "off" }
    const removed = await serialized(() => http.remove(subscription.endpoint))
    if (!removed.ok) return { status: "error", message: removed.message }
    if (!await subscription.unsubscribe()) return { status: "error", message: "The browser could not unsubscribe." }
    return { status: "off" }
  } catch (cause) {
    return { status: "error", message: cause instanceof Error ? cause.message : "This browser could not unsubscribe." }
  }
}

function decodeKey(value: string): Uint8Array<ArrayBuffer> | undefined {
  if (!/^[A-Za-z0-9_-]+$/.test(value)) return undefined
  try {
    const bytes = atob(value.replaceAll("-", "+").replaceAll("_", "/").padEnd(Math.ceil(value.length / 4) * 4, "="))
    const key = new Uint8Array(bytes.length)
    for (let index = 0; index < bytes.length; index += 1) key[index] = bytes.charCodeAt(index)
    return key.length === 65 && key[0] === 4 ? key : undefined
  } catch { return undefined }
}

function encodeKey(bytes: Uint8Array): string {
  let binary = ""
  for (const byte of bytes) binary += String.fromCharCode(byte)
  return btoa(binary).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "")
}
