import { noticeSequence, quotaKey, type RemoteNoticePresentation, type RemoteQuota } from "@ycoding-ai/remote"
import { alertCopy, alertTag, quotaCopy, systemAlertCopy, type AlertNotice } from "./alert"
import { externalKind, type ExternalKind } from "./coordination"
import { playAttentionCue } from "./voice-audition"
import { readAttentionSound, readNotificationPreferences, type NotificationCategory, type NotificationPreferences } from "./preferences"

export type RemoteNotificationView = {
  readonly id: string
  readonly category: NotificationCategory
  readonly title: string
  readonly body: string
  readonly at: number
  readonly sessionID?: string
  readonly sessionTitle?: string
  readonly deviceID?: string
  readonly synced: boolean
  readonly live: boolean
}

export const NOTICE_WINDOW = 200
const LOCAL_LIMIT = 50
const QUOTA_SEEN_LIMIT = 100

type SyncedNotice = {
  readonly id: string
  readonly category: NotificationCategory
  readonly at: number
  readonly sessionID: string
  readonly sessionTitle?: string
}

/**
 * Fixed in-app copy per category. System alerts for relay notices use `alertCopy`,
 * which adds the Session title and what the Session needs.
 */
export const NOTIFICATION_TEXT: Record<NotificationCategory, { readonly title: string; readonly body: string }> = {
  "agent-completed": { title: "YCoding — work finished", body: "A session finished all its work." },
  "approval-requested": { title: "YCoding — needs your attention", body: "A session needs attention. Open it to review." },
  "machine-offline": { title: "YCoding — machine offline", body: "The connected machine stopped reporting." },
  "quota-pace": { title: "YCoding — quota pace", body: "A provider quota needs attention. Open Usage to review." },
}

/**
 * Category of one live event payload, or `undefined` when it is not worth an
 * alert. Durable and ephemeral payloads are read the same way, because the relay
 * forwards both.
 */
export function notificationCategory(payload: unknown): NotificationCategory | undefined {
  if (!isRecord(payload) || !isRecord(payload.data)) return undefined
  const type = stringField(payload.type)
  if (type === undefined) return undefined
  switch (type) {
    case "guardrail.decided":
      return isBlockingDecision(payload.data.decision) ? "approval-requested" : undefined
    default:
      return undefined
  }
}

export type DesktopAlert = { readonly title: string; readonly body: string; readonly tag: string; readonly sessionID?: string; readonly notice?: AlertNotice; readonly usageDeviceID?: string; readonly renotify?: true }

export type DesktopNotifier = {
  readonly show: (alert: DesktopAlert) => void
  readonly close?: (tags: readonly string[]) => void
  readonly dispose: (retainMachineOffline?: boolean) => void
}

export type DesktopRegistration = {
  readonly showNotification: (title: string, options?: NotificationOptions & { readonly renotify?: boolean }) => Promise<void>
  readonly getNotifications: () => Promise<readonly { readonly tag: string; close: () => void }[]>
}

/**
 * Shows alerts through the service worker registration, the notification path that
 * installed phone apps support too, so the worker's click handler opens the Session.
 * It never requests permission: the settings page asks explicitly, and an ungranted
 * browser or a page without a registered worker stays silent.
 */
export function createDesktopNotifier(registration: () => Promise<DesktopRegistration | undefined> = workerRegistration): DesktopNotifier {
  const raised = new Map<string, number>()
  const pending = new Map<string, number>()
  let showSequence = 0
  return {
    show: (alert) => {
      if (typeof Notification === "undefined" || Notification.permission !== "granted") return
      const relayProtocol = 5
      const tag = alertTag(alert.tag, relayProtocol)
      const data = {
        ...(alert.sessionID !== undefined ? { sessionID: alert.sessionID, ...alert.notice }
          : alert.usageDeviceID !== undefined ? { quota: true, deviceID: alert.usageDeviceID } : {}),
        ...(relayProtocol === undefined ? {} : { relayProtocol }),
      }
      const sequence = ++showSequence
      pending.set(tag, sequence)
      raised.delete(tag)
      raised.set(tag, sequence)
      for (const oldest of raised.keys()) {
        if (raised.size <= NOTICE_WINDOW) break
        raised.delete(oldest)
      }
      void registration().then(async (worker) => {
        if (worker === undefined) {
          if (raised.get(tag) === sequence) raised.delete(tag)
          return
        }
        const copy = await systemAlertCopy(alert.title, alert.body)
        if (pending.get(tag) !== sequence || Notification.permission !== "granted") return
        await worker.showNotification(copy.title, {
          body: copy.body, tag, ...(alert.renotify ? { renotify: true } : {}), icon: "/icons/icon-256.png", badge: "/icons/icon-256.png",
          ...(Object.keys(data).length === 0 ? {} : { data }),
        })
        if (!pending.has(tag) && !raised.has(tag)) {
          const open = await worker.getNotifications()
          if (!raised.has(tag)) for (const item of open) if (item.tag === tag) item.close()
        }
      }).catch(() => {
        if (raised.get(tag) === sequence) raised.delete(tag)
      }).finally(() => {
        if (pending.get(tag) === sequence) pending.delete(tag)
      })
    },
    close: (rawTags) => {
      const targets = new Set(rawTags.map((raw) => raw.startsWith("v5-") ? raw : alertTag(raw, 5)))
      for (const tag of targets) pending.delete(tag)
      const matched = new Set([...targets].filter((tag) => raised.delete(tag)))
      if (matched.size === 0) return
      void registration().then((worker) => worker?.getNotifications()).then((open) => {
        for (const notification of open ?? []) if (matched.has(notification.tag) && !raised.has(notification.tag)) notification.close()
      }).catch(() => undefined)
    },
    dispose: (retainMachineOffline = false) => {
      const discard = (tag: string) => !retainMachineOffline || !/-offline-\d+$/.test(tag)
      for (const tag of pending.keys()) if (discard(tag)) pending.delete(tag)
      const tags = new Set([...raised.keys()].filter(discard))
      for (const tag of tags) raised.delete(tag)
      if (tags.size === 0 && (!retainMachineOffline || raised.size === 0)) return
      void registration().then((worker) => worker?.getNotifications()).then((open) => {
        for (const notification of open ?? []) if (tags.has(notification.tag) && !raised.has(notification.tag)) notification.close()
        if (retainMachineOffline && open !== undefined) {
          const remaining = new Set(open.map((notification) => notification.tag))
          for (const tag of raised.keys()) if (!remaining.has(tag)) raised.delete(tag)
        }
      }).catch(() => undefined)
    },
  }
}

async function workerRegistration(): Promise<DesktopRegistration | undefined> {
  if (typeof navigator === "undefined" || !("serviceWorker" in navigator)) return undefined
  const registration = await navigator.serviceWorker.getRegistration()
  if (registration?.active) return registration
  if (!registration) await navigator.serviceWorker.register("/sw.js", { type: "module" })
  return navigator.serviceWorker.ready
}

export type NotificationDeliveryOptions = {
  readonly preferences?: () => NotificationPreferences
  readonly cue?: (category: NotificationCategory) => void
  readonly desktop?: DesktopNotifier
  readonly now?: () => number
  readonly externalAllowed?: (sessionID: string | undefined, kind: ExternalKind | undefined) => boolean
}

export type NotificationDelivery = {
  readonly deliver: (category: NotificationCategory, context?: { readonly sessionID?: string; readonly sessionTitle?: string }) => void
  readonly receive: (notice: SyncedNotice, deviceID: string) => void
  readonly offline: (deviceID: string, at: number) => void
  readonly present: (items: readonly RemoteNoticePresentation[], deviceID: string) => void
  readonly quota: (quota: RemoteQuota, deviceID: string, at: number) => void
  readonly replaceSynced: (notices: readonly SyncedNotice[], deviceID?: string) => void
  readonly appendSynced: (notices: readonly SyncedNotice[], deviceID?: string) => void
  readonly entries: () => readonly RemoteNotificationView[]
  readonly syncedLoaded: () => number
  readonly syncedHidden: () => number
  readonly oldestSynced: () => string | undefined
  readonly setSessionTitle: (sessionID: string, title: string) => boolean
  readonly updateSessionTitle: (sessionID: string, title: string | undefined) => boolean
  readonly remove: (ids: readonly string[]) => void
  readonly clearSynced: () => void
  readonly dispose: (retainMachineOffline?: boolean, closeSystemAlerts?: boolean) => void
}

export function createNotificationDelivery(options: NotificationDeliveryOptions = {}): NotificationDelivery {
  const preferences = options.preferences ?? (() => readNotificationPreferences())
  const desktop = options.desktop ?? createDesktopNotifier()
  const now = options.now ?? (() => Date.now())
  const cue = options.cue ?? ((category: NotificationCategory) => playAttentionCue(readAttentionSound(), category === "agent-completed" ? "done" : "listen"))
  const externalAllowed = options.externalAllowed ?? (() => true)
  let entries: readonly RemoteNotificationView[] = []
  let hidden = new Set<string>()
  const quotaSeen = new Set<string>()
  const presentedTags = new Map<string, string>()

  const rememberPresentedTag = (noticeID: string, tag: string) => {
    presentedTags.delete(noticeID)
    presentedTags.set(noticeID, tag)
    for (const oldest of presentedTags.keys()) {
      if (presentedTags.size <= NOTICE_WINDOW) break
      presentedTags.delete(oldest)
    }
  }

  const alert = (category: NotificationCategory, sessionID?: string, tag = sessionID === undefined ? `ycoding-remote-${category}` : `ycoding-${sessionID}-${category}`) => {
    if (!preferences()[category].desktop) return
    desktop.show({ ...NOTIFICATION_TEXT[category], tag, ...(sessionID === undefined ? {} : { sessionID }) })
  }
  const view = (notice: { readonly id: string; readonly category: NotificationCategory; readonly at: number; readonly sessionID?: string; readonly sessionTitle?: string; readonly deviceID?: string }, synced: boolean, live: boolean): RemoteNotificationView => ({
    id: notice.id, category: notice.category, ...NOTIFICATION_TEXT[notice.category], at: notice.at, synced, live,
    ...(notice.sessionID === undefined ? {} : { sessionID: notice.sessionID }),
    ...(notice.sessionTitle === undefined ? {} : { sessionTitle: notice.sessionTitle }),
    ...(notice.deviceID === undefined ? {} : { deviceID: notice.deviceID }),
  })
  const listed = (category: NotificationCategory) => preferences()[category]["in-app"]
  const sequence = (id: string) => noticeSequence(id) ?? 0
  const newestFirst = (left: RemoteNotificationView, right: RemoteNotificationView) =>
    right.at - left.at || (left.synced && right.synced ? sequence(right.id) - sequence(left.id) : 0)
  const known = (id: string) => hidden.has(id) || entries.some((entry) => entry.id === id)
  const bounded = (next: readonly RemoteNotificationView[]) => {
    const ordered = [...next].sort(newestFirst)
    const local = ordered.filter((entry) => !entry.synced).slice(0, LOCAL_LIMIT)
    const synced = [...ordered.filter((entry) => entry.synced).map((entry) => entry.id), ...hidden].sort((left, right) => sequence(right) - sequence(left))
    const kept = new Set(synced.slice(0, NOTICE_WINDOW))
    hidden = new Set([...hidden].filter((id) => kept.has(id)))
    entries = [...local, ...ordered.filter((entry) => entry.synced && kept.has(entry.id))].sort(newestFirst)
  }
  const addLocal = (entry: RemoteNotificationView) => {
    if (!listed(entry.category)) return
    bounded([...entries, entry])
    cue(entry.category)
  }
  const admit = (notice: SyncedNotice, live: boolean, deviceID?: string) => {
    if (known(notice.id)) return undefined
    if (!listed(notice.category)) {
      hidden.add(notice.id)
      return undefined
    }
    return view(deviceID === undefined ? notice : { ...notice, deviceID }, true, live)
  }

  return {
    deliver: (category, context) => {
      if (context?.sessionID !== undefined && entries.some((entry) => entry.synced && entry.sessionID === context.sessionID && entry.category === category)) return
      addLocal(view({ id: `notice_local_${crypto.randomUUID()}`, category, at: now(), ...context }, false, true))
    },
    offline: (deviceID, at) => {
      const id = `offline_${deviceID}_${at}`
      if (known(id)) return
      addLocal(view({ id, category: "machine-offline", at }, false, true))
    },
    quota: (quota, deviceID, at) => {
      const id = `quota_${deviceID}_${quotaKey(quota)}`
      if (quotaSeen.has(id)) return
      quotaSeen.add(id)
      for (const oldest of [...quotaSeen].slice(0, Math.max(0, quotaSeen.size - QUOTA_SEEN_LIMIT))) quotaSeen.delete(oldest)
      addLocal({ ...view({ id, category: "quota-pace", at }, false, true), ...quotaCopy(quota.milestone), deviceID })
    },
    present: (items, deviceID) => {
      for (const item of items) {
        if (item.kind === "quota") {
          if (preferences()["quota-pace"].desktop)
            desktop.show({ ...quotaCopy(item.milestone), tag: `ycoding-${deviceID}-quota-${quotaKey(item)}`, usageDeviceID: deviceID })
          continue
        }
        if (item.kind === "offline") {
          alert("machine-offline", undefined, `ycoding-${deviceID}-offline-${item.at}`)
          continue
        }
        const kind = externalKind(item.notice.category, item.detail?.need)
        if (preferences()[kind === "failure" ? "task-failed" : item.notice.category].desktop && externalAllowed(item.notice.sessionID, kind)) {
          const tag = `ycoding-${deviceID}-${item.notice.id}`
          if (!item.detail?.repeat && presentedTags.get(item.notice.id) === tag) continue
          rememberPresentedTag(item.notice.id, tag)
          desktop.show({ ...alertCopy(item.notice.category, item.detail), tag,
            sessionID: item.notice.sessionID, notice: { deviceID, noticeID: item.notice.id }, ...(item.detail?.repeat ? { renotify: true } : {}) })
        }
      }
    },
    receive: (notice, deviceID) => {
      if (known(notice.id)) return
      const entry = admit(notice, true, deviceID)
      const local = entries.filter((item) => item.synced || item.sessionID !== notice.sessionID || item.category !== notice.category)
      const replacedLocal = local.length < entries.length
      bounded(entry === undefined ? local : [...local, entry])
      if (entry && !replacedLocal) cue(entry.category)
    },
    replaceSynced: (notices, deviceID) => {
      hidden = new Set()
      entries = entries.filter((entry) => !entry.synced)
      const admitted = notices.flatMap((notice) => admit(notice, false, deviceID) ?? [])
      bounded([...entries, ...admitted])
    },
    appendSynced: (notices, deviceID) => {
      const admitted = notices.flatMap((notice) => admit(notice, false, deviceID) ?? [])
      bounded([...entries, ...admitted])
    },
    entries: () => entries,
    syncedLoaded: () => entries.filter((entry) => entry.synced).length + hidden.size,
    syncedHidden: () => hidden.size,
    oldestSynced: () => [...entries.filter((entry) => entry.synced).map((entry) => entry.id), ...hidden]
      .reduce<string | undefined>((oldest, id) => (oldest === undefined || sequence(id) < sequence(oldest) ? id : oldest), undefined),
    setSessionTitle: (sessionID, title) => {
      if (!entries.some((entry) => entry.sessionID === sessionID && entry.sessionTitle === undefined)) return false
      entries = entries.map((entry) => entry.sessionID === sessionID && entry.sessionTitle === undefined ? { ...entry, sessionTitle: title } : entry)
      return true
    },
    updateSessionTitle: (sessionID, title) => {
      if (title === undefined) {
        if (!entries.some((entry) => entry.sessionID === sessionID && entry.sessionTitle !== undefined)) return false
        entries = entries.map((entry) => entry.sessionID !== sessionID || entry.sessionTitle === undefined ? entry : {
          id: entry.id,
          category: entry.category,
          title: entry.title,
          body: entry.body,
          at: entry.at,
          ...(entry.sessionID === undefined ? {} : { sessionID: entry.sessionID }),
          ...(entry.deviceID === undefined ? {} : { deviceID: entry.deviceID }),
          synced: entry.synced,
          live: entry.live,
        })
        return true
      }
      if (!entries.some((entry) => entry.sessionID === sessionID && entry.sessionTitle !== title)) return false
      entries = entries.map((entry) => entry.sessionID === sessionID && entry.sessionTitle !== title ? { ...entry, sessionTitle: title } : entry)
      return true
    },
    remove: (ids) => {
      const closedTags = ids.flatMap((id) => {
        const tag = presentedTags.get(id)
        if (tag === undefined) return []
        presentedTags.delete(id)
        return [tag]
      })
      if (closedTags.length > 0) desktop.close?.(closedTags)
      entries = entries.filter((entry) => !ids.includes(entry.id))
      hidden = new Set([...hidden].filter((id) => !ids.includes(id)))
    },
    clearSynced: () => {
      const closedTags = [...presentedTags.values()]
      presentedTags.clear()
      if (closedTags.length > 0) desktop.close?.(closedTags)
      entries = entries.filter((entry) => !entry.synced)
      hidden = new Set()
    },
    dispose: (retainMachineOffline = false, closeSystemAlerts = true) => {
      quotaSeen.clear()
      presentedTags.clear()
      if (closeSystemAlerts) desktop.dispose(retainMachineOffline)
      entries = retainMachineOffline ? entries.filter((entry) => entry.category === "machine-offline") : []
      hidden = new Set()
    },
  }
}

function isBlockingDecision(value: unknown): boolean {
  return value === "deny" || value === "cap_exceeded"
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function stringField(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined
}
