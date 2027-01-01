import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount, type JSX } from "solid-js"
import { Icon, type IconName } from "../../ui/icon"
import { useRemote } from "../context"
import { createPushHttp } from "../http"
import { browserPushPlatform, enablePush, notificationPermission, onNotificationReturn, syncPushState, type PushStatus } from "../push"
import { NOTICE_WINDOW, NOTIFICATION_TEXT, type RemoteNotificationView } from "../notifications"
import type { MutationToast, NoticeSyncState } from "../store"
import { pushCategoriesFor, readNotificationPreferences, type NotificationCategory } from "../preferences"
import type { PendingRequestView, ReviewItemView, SessionView } from "../projection"
import { Toast, maxToasts } from "./toast"
import "./notifications.css"

const READ_STORAGE_KEY = "ycoding.notifications.read.v1"
const READ_STORAGE_LIMIT = 200

const kinds: Record<NotificationCategory, { readonly icon: IconName; readonly label: string }> = {
  "agent-completed": { icon: "check", label: "Work finished" },
  "approval-requested": { icon: "shield", label: "Needs your attention" },
  "machine-offline": { icon: "devices", label: "Machine offline" },
  "quota-pace": { icon: "usage", label: "Quota pace" },
}

export type NotificationItemState = RemoteNotificationView & {
  readonly read?: boolean
  readonly resolved?: boolean
  readonly messageID?: string
  readonly turnID?: string
  readonly requestID?: string
  readonly reviewItemID?: string
  readonly source?: "notice" | "request" | "review" | "waiting"
  readonly absorbedNoticeIDs?: readonly string[]
  readonly absorbedSyncedCount?: number
}

export function notificationReadKey(entry: Pick<NotificationItemState, "id" | "deviceID" | "sessionID" | "requestID" | "reviewItemID">): string {
  const device = entry.deviceID ?? ""
  const session = entry.sessionID ?? ""
  if (entry.requestID) return `req:${device}:${session}:${entry.requestID}`
  if (entry.reviewItemID) return `rvw:${device}:${session}:${entry.reviewItemID}`
  return `ntc:${entry.id}`
}

function browserStorage(): Storage | undefined {
  if (typeof window === "undefined") return undefined
  try {
    return window.localStorage
  } catch {
    return undefined
  }
}

export function loadReadAlertKeys(storage: Pick<Storage, "getItem"> | undefined = browserStorage()): ReadonlySet<string> {
  if (storage === undefined) return new Set()
  try {
    const raw = storage.getItem(READ_STORAGE_KEY)
    if (!raw) return new Set()
    const parsed: unknown = JSON.parse(raw)
    if (!Array.isArray(parsed)) return new Set()
    return new Set(parsed.filter((item): item is string => typeof item === "string" && item.length > 0).slice(-READ_STORAGE_LIMIT))
  } catch {
    return new Set()
  }
}

export function saveReadAlertKeys(keys: ReadonlySet<string>, storage: Pick<Storage, "setItem"> | undefined = browserStorage()): void {
  if (storage === undefined) return
  try {
    const capped = [...keys].slice(-READ_STORAGE_LIMIT)
    storage.setItem(READ_STORAGE_KEY, JSON.stringify(capped))
  } catch {
    return
  }
}

function stringMetadata(metadata: Readonly<Record<string, unknown>> | undefined, key: string): string | undefined {
  const value = metadata?.[key]
  return typeof value === "string" && value.length > 0 ? value : undefined
}

function reviewBody(item: ReviewItemView): string {
  if (item.kind === "guardrail") return `${item.action} · ${item.resources.join(" ") || item.detail}`
  if (item.kind === "permission") return `${item.action}${item.resources.length > 0 ? ` · ${item.resources.join(" ")}` : ""}`
  if (item.kind === "subagent_question") return item.text
  if (item.kind === "question") return item.form.metadata?.kind === "question" ? item.form.fields[0]?.description || item.form.title : item.form.title
  return "Uncertain tool calls"
}

function requestBody(request: PendingRequestView): string {
  if (request.kind === "guardrail") return `${request.action} · ${request.resources.join(" ") || request.reason}`
  if (request.kind === "permission") return `${request.action}${request.resources.length > 0 ? ` · ${request.resources.join(" ")}` : ""}`
  return request.form.title
}

function requestSignature(kind: string, sessionID: string, action: string, resources: readonly string[]): string {
  return JSON.stringify([kind, sessionID, action, resources])
}

const waitingID = (sessionID: string) => `waiting:${sessionID}`

export function joinActionableNotifications(input: {
  readonly notices: readonly NotificationItemState[]
  readonly view: SessionView | undefined
  readonly activeDeviceID: string | undefined
  readonly sessions?: readonly { readonly id: string; readonly title?: string }[]
  readonly viewParentID?: string
  readonly status?: { readonly attention: ReadonlySet<string>; readonly failed: ReadonlySet<string>; readonly lost: ReadonlySet<string>; readonly since?: ReadonlyMap<string, number> }
  readonly readKeys?: ReadonlySet<string>
  readonly now?: number
}): readonly NotificationItemState[] {
  const deviceID = input.activeDeviceID
  const view = input.view
  const readKeys = input.readKeys ?? new Set<string>()
  const answered = (entry: NotificationItemState) => {
    const status = input.status
    if (status === undefined || !entry.synced || entry.category !== "approval-requested" || !entry.sessionID) return false
    return !status.attention.has(entry.sessionID) && !status.failed.has(entry.sessionID) && !status.lost.has(entry.sessionID)
  }
  const titleBySession = new Map<string, string>()
  for (const session of input.sessions ?? []) {
    if (session.title) titleBySession.set(session.id, session.title)
  }
  if (view?.title) titleBySession.set(view.id, view.title)

  const derived: NotificationItemState[] = []
  const reviewIDs = new Set<string>()
  const reviewSignatures = new Map<string, number>()

  if (view !== undefined) {
    for (const item of view.review?.items ?? []) {
      const sessionID = item.sessionID
      const title = item.sessionTitle || titleBySession.get(sessionID) || sessionID
      titleBySession.set(sessionID, title)
      reviewIDs.add(item.itemID)
      if (item.kind === "guardrail" || item.kind === "permission") {
        reviewSignatures.set(requestSignature(item.kind, sessionID, item.action, item.resources), derived.length)
      }
      const messageID = item.kind === "recovery" ? item.tools[0]?.messageID : undefined
      derived.push({
        id: `review:${item.itemID}`,
        category: "approval-requested",
        title: "YCoding — needs your attention",
        body: reviewBody(item),
        at: item.created,
        sessionID,
        sessionTitle: title,
        ...(deviceID === undefined ? {} : { deviceID }),
        synced: false,
        live: false,
        resolved: false,
        reviewItemID: item.itemID,
        source: "review",
        ...(messageID === undefined ? {} : { messageID }),
      })
    }

    for (const request of view.requests) {
      if (reviewIDs.has(request.id)) continue
      const sessionID = request.kind === "guardrail" ? request.sessionID : request.kind === "form" ? request.form.sessionID : view.id
      const messageID = request.kind === "permission" || request.kind === "guardrail" ? stringMetadata(request.metadata, "messageID") : undefined
      const turnID = request.kind === "permission" || request.kind === "guardrail" ? stringMetadata(request.metadata, "turnID") : undefined
      if (request.kind === "guardrail" || request.kind === "permission") {
        const existingIndex = reviewSignatures.get(requestSignature(request.kind, sessionID, request.action, request.resources))
        if (existingIndex !== undefined) {
          const existing = derived[existingIndex]!
          derived[existingIndex] = {
            ...existing,
            ...(existing.messageID === undefined && messageID !== undefined ? { messageID } : {}),
            ...(existing.turnID === undefined && turnID !== undefined ? { turnID } : {}),
          }
          continue
        }
      }
      const title = titleBySession.get(sessionID) || sessionID
      derived.push({
        id: `request:${request.id}`,
        category: "approval-requested",
        title: "YCoding — needs your attention",
        body: requestBody(request),
        at: request.kind === "guardrail" ? (request.created ?? request.askedAt) : request.askedAt,
        sessionID,
        sessionTitle: title,
        ...(deviceID === undefined ? {} : { deviceID }),
        synced: false,
        live: false,
        resolved: false,
        requestID: request.id,
        source: "request",
        ...(messageID === undefined ? {} : { messageID }),
        ...(turnID === undefined ? {} : { turnID }),
      })
    }
  }

  const covered = new Set([...derived, ...input.notices].flatMap((entry) => entry.category === "approval-requested" && entry.sessionID ? [entry.sessionID] : []))
  if (view !== undefined && derived.length > 0) {
    covered.add(view.id)
    if (input.viewParentID !== undefined) covered.add(input.viewParentID)
  }
  for (const sessionID of input.status?.attention ?? []) {
    if (covered.has(sessionID) || input.status!.failed.has(sessionID) || input.status!.lost.has(sessionID)) continue
    const title = titleBySession.get(sessionID)
    derived.push({
      id: waitingID(sessionID),
      category: "approval-requested",
      ...NOTIFICATION_TEXT["approval-requested"],
      at: input.status!.since?.get(sessionID) ?? input.now ?? 0,
      sessionID,
      ...(title === undefined ? {} : { sessionTitle: title }),
      ...(deviceID === undefined ? {} : { deviceID }),
      synced: false,
      live: false,
      resolved: false,
      source: "waiting",
    })
  }

  const firstDerivedByKey = new Map<string, number>()
  derived.forEach((entry, index) => {
    const key = attentionKey(entry)
    if (key !== undefined && !firstDerivedByKey.has(key)) firstDerivedByKey.set(key, index)
  })

  const remainingNotices: NotificationItemState[] = []
  for (const entry of input.notices) {
    const normalized: NotificationItemState = entry.deviceID === undefined && deviceID !== undefined ? { ...entry, deviceID } : entry
    const key = attentionKey(normalized)
    const targetIndex = key === undefined ? undefined : firstDerivedByKey.get(key)
    if (targetIndex !== undefined) {
      const target = derived[targetIndex]!
      derived[targetIndex] = {
        ...target,
        absorbedNoticeIDs: [...(target.absorbedNoticeIDs ?? []), entry.id],
        absorbedSyncedCount: (target.absorbedSyncedCount ?? 0) + (entry.synced ? 1 : 0),
      }
      continue
    }
    remainingNotices.push({ ...normalized, source: normalized.source ?? "notice" })
  }

  return [...derived, ...remainingNotices]
    .map((entry) => ({
      ...entry,
      read: entry.read === true || readKeys.has(notificationReadKey(entry)),
      ...(answered(entry) ? { resolved: true } : {}),
    }))
    .sort((a, b) => b.at - a.at)
}

export function isNotificationUnread(entry: NotificationItemState): boolean {
  return entry.read !== true
}

export function isNotificationResolved(entry: NotificationItemState): boolean {
  return entry.resolved === true
}

export function notificationTurnTarget(entry: NotificationItemState): { readonly sessionID: string; readonly turnID: string } | undefined {
  const turnID = entry.messageID ?? entry.turnID
  if (!entry.sessionID || !turnID) return undefined
  return { sessionID: entry.sessionID, turnID }
}

export type ActionableSessionGroup = {
  readonly sessionID: string
  readonly label: string
  readonly count: number
  readonly unreadCount: number
  readonly items: readonly NotificationItemState[]
}

function attentionKey(entry: NotificationItemState) {
  if (entry.category !== "approval-requested" || !entry.sessionID || isNotificationResolved(entry)) return undefined
  return JSON.stringify([entry.deviceID, entry.sessionID])
}

export function groupActionableAlertsBySession(entries: readonly NotificationItemState[]): readonly ActionableSessionGroup[] {
  const groups = new Map<string, NotificationItemState[]>()
  for (const entry of entries) {
    const key = attentionKey(entry)
    if (!key) continue
    const list = groups.get(key)
    if (list) list.push(entry)
    else groups.set(key, [entry])
  }
  return [...groups.values()].map(items => ({
    sessionID: items[0]!.sessionID!,
    label: items.find(item => item.sessionTitle)?.sessionTitle ?? items[0]!.sessionID!,
    count: items.length,
    unreadCount: items.filter(isNotificationUnread).length,
    items,
  }))
}

function partitionDayItems(entries: readonly NotificationItemState[]) {
  const groups = new Map(
    groupActionableAlertsBySession(entries)
      .filter((group) => group.count > 1 || group.items.some((item) => item.source === "request" || item.source === "review"))
      .map((group) => [attentionKey(group.items[0]!), group]),
  )
  const blocks = new Map<string, { readonly kind: "item"; readonly item: NotificationItemState } | { readonly kind: "session"; readonly group: ActionableSessionGroup }>()
  for (const entry of entries) {
    const key = attentionKey(entry)
    const group = key === undefined ? undefined : groups.get(key)
    if (group) blocks.set(`session:${key}`, { kind: "session", group })
    else blocks.set(`item:${entry.id}`, { kind: "item", item: entry })
  }
  return blocks
}

export function notificationAge(at: number, now: number): string {
  const minutes = Math.max(0, Math.floor((now - at) / 60_000))
  if (minutes < 1) return "now"
  if (minutes < 60) return `${minutes}m`
  const hours = Math.floor(minutes / 60)
  return hours < 24 ? `${hours}h` : new Date(at).toLocaleDateString()
}

export function groupNotifications<T extends RemoteNotificationView>(entries: readonly T[], now: number): readonly { readonly label: string; readonly items: readonly T[] }[] {
  const today = new Date(now).toDateString()
  const yesterday = new Date(new Date(now).setHours(0, 0, 0, 0) - 1).toDateString()
  return entries.reduce<{ readonly label: string; readonly items: readonly T[] }[]>((groups, entry) => {
    const date = new Date(entry.at)
    const day = date.toDateString()
    const label = day === today ? "Today" : day === yesterday ? "Yesterday" : date.toLocaleDateString()
    const previous = groups.at(-1)
    if (previous?.label === label) groups[groups.length - 1] = { label, items: [...previous.items, entry] }
    else groups.push({ label, items: [entry] })
    return groups
  }, [])
}

export function newlyAddedNotifications(seen: ReadonlySet<string>, entries: readonly RemoteNotificationView[]) {
  return entries.filter((entry) => entry.live && !entry.synced && entry.category === "approval-requested" && !seen.has(entry.id))
}

export function enqueueToasts(current: readonly RemoteNotificationView[], added: readonly RemoteNotificationView[]) {
  const IDs = new Set(added.map((entry) => entry.id))
  return [...added, ...current.filter((entry) => !IDs.has(entry.id))].slice(0, maxToasts)
}

export function noticeCenterView(sync: NoticeSyncState, entries: readonly NotificationItemState[]) {
  const absorbedSynced = entries.reduce((sum, entry) => sum + (entry.absorbedSyncedCount ?? 0), 0)
  const readSynced = entries.filter((entry) => entry.synced && !isNotificationUnread(entry)).length
  const unread = Math.max(0, sync.total - absorbedSynced - readSynced) + entries.filter((entry) => !entry.synced && isNotificationUnread(entry)).length
  const failed = sync.status === "error"
  const older = sync.total > sync.loaded
  return {
    unread,
    failed,
    hasMore: older && sync.loaded < NOTICE_WINDOW,
    capped: older && sync.loaded >= NOTICE_WINDOW,
    remaining: Math.max(0, sync.total - sync.loaded),
    badge: failed ? "!" : unread > 9 ? "9+" : unread > 0 ? String(unread) : "",
    label: `Notifications${unread ? `, ${unread} unread` : ""}${failed ? ", sync unavailable" : ""}`,
  }
}

export function systemAlertsView(status: PushStatus | undefined, enabled: boolean, detail: string) {
  switch (status) {
    case undefined: return undefined
    case "on": return enabled ? { text: "System alerts are on for this device." } : undefined
    case "off": return { text: "System alerts are off. Turn them on to hear about finished work and approvals when YCoding is closed.", action: "Turn on System alerts" }
    case "needs-setup": return { text: "System alerts are off for closed-app use: this device has no active push subscription.", action: "Re-enable" }
    case "error": return { text: detail ? `System alerts could not be turned on: ${detail}` : "System alerts could not be set up on this device.", action: "Try again" }
    case "blocked": return { text: "System alerts are blocked. Allow notifications for this site in your browser settings." }
    case "unavailable": return { text: "This server has not enabled System alerts." }
    case "unsupported": return { text: "System alerts are unavailable in this browser. On iPhone or iPad, install YCoding to your Home Screen." }
  }
}

export function retainAlertFocus(row: HTMLElement, container: string, action: string, fallback: () => HTMLElement | undefined) {
  onCleanup(() => {
    if (!row.contains(document.activeElement)) return
    const list = row.closest<HTMLElement>(container)
    if (!list) return
    const index = [...list.querySelectorAll(action)].findIndex(button => row.contains(button))
    queueMicrotask(() => {
      if (!list.isConnected || document.activeElement !== document.body) return
      const actions = list.querySelectorAll<HTMLButtonElement>(action)
      const next = actions[Math.min(index, actions.length - 1)]
      const target = next?.disabled ? next.parentElement?.querySelector<HTMLButtonElement>("button:enabled") : next
      const focus = target ?? fallback()
      focus?.focus()
    })
  })
}

function NotificationFeed(props: {
  readonly notifications: () => readonly NotificationItemState[]
  readonly sync: () => NoticeSyncState
  readonly view: () => ReturnType<typeof noticeCenterView>
  readonly groups: () => readonly { readonly label: string; readonly items: readonly NotificationItemState[] }[]
  readonly clock: () => number
  readonly alerts: () => ReturnType<typeof systemAlertsView>
  readonly pushBusy: () => boolean
  readonly onEnableAlerts: (event: MouseEvent) => void
  readonly onReadItem: (entry: NotificationItemState) => void
  readonly onOpenSession: (sessionID: string) => void
  readonly onOpenTurn?: (sessionID: string, turnID: string) => void
  readonly onOpenUsage: (deviceID: string) => void
  readonly onDismiss: (entry: NotificationItemState) => void
  readonly emptyFocus: () => HTMLElement | undefined
  readonly onAfterOpen?: () => void
}): JSX.Element {
  const remote = useRemote()
  const failed = () => props.view().failed
  const hasMore = () => props.view().hasMore
  const capped = () => props.view().capped
  return (
    <>
      <Show when={failed()}>
        <div class="yc-notification-panel__error" role="alert">
          <span>{props.sync().message}</span>
          <button type="button" class="yc-notification-panel__retry" onClick={() => void remote.store.reloadNotifications()}>Retry</button>
        </div>
      </Show>
      <Show when={props.alerts()}>{(view) => (
        <div class="yc-notification-panel__alerts">
          <span class="yc-notification-panel__alerts-text" role="status" aria-live="polite">{view().text}</span>
          <Show when={view().action}>{(action) => <button type="button" class="button button--secondary button--small" aria-busy={props.pushBusy()} onClick={(event) => props.onEnableAlerts(event)}>{props.pushBusy() ? "Turning on…" : action()}</button>}</Show>
        </div>
      )}</Show>
      <div class="yc-notification-panel__scroll">
        <Show when={props.notifications().length > 0} fallback={<div class="yc-notification-panel__empty">
          <Icon name={props.sync().status === "ready" && props.sync().total === 0 ? "check" : "bell"} size={24} />
          <strong>{failed() ? "Notification sync unavailable" : props.sync().status === "loading" ? "Checking for news…" : props.sync().total > 0 ? "Notices hidden by settings" : "You're all caught up"}</strong>
          <span>{props.sync().total > 0 ? "Load older notices or change In app settings." : failed() ? "Retry to check stored notices." : "New activity lands here."}</span>
        </div>}>
          <For each={props.groups().map((group) => group.label)}>{(label) => {
            const entries = () => props.groups().find((group) => group.label === label)?.items ?? []
            const blocks = createMemo(() => partitionDayItems(entries()))
            return <section class="yc-notification-group" aria-label={label}>
              <h3>{label}</h3>
              <ul data-stagger><For each={[...blocks().keys()]}>{(key) => {
                const block = () => blocks().get(key)
                const renderItem = (item: () => NotificationItemState | undefined) => (
                  <Show when={item()}>{(current) => {
                    const target = () => notificationTurnTarget(current())
                    const derived = () => current().source === "request" || current().source === "review"
                    return (
                      <li
                        ref={row => retainAlertFocus(row, ".yc-notification-panel__scroll", ".yc-notification__dismiss", props.emptyFocus)}
                        class={`yc-notification yc-notification--${current().category}`}
                        data-alert-source={current().source ?? "notice"}
                        data-alert-session={current().sessionID}
                        data-read={isNotificationUnread(current()) ? "false" : "true"}
                        data-resolved={isNotificationResolved(current()) ? "true" : undefined}
                        data-request-id={current().requestID ?? current().reviewItemID}
                      >
                        <Show when={isNotificationUnread(current())}><span class="yc-notification__unread" aria-label="Unread" /></Show>
                        <span class="yc-notification__icon" aria-hidden="true"><Icon name={kinds[current().category].icon} size={16} /></span>
                        <button type="button" class="yc-notification__open" disabled={!current().sessionID && !current().deviceID} onClick={() => {
                          const entry = current()
                          const sessionID = entry.sessionID
                          const deviceID = entry.deviceID
                          if (!sessionID && !deviceID) return
                          if (isNotificationUnread(entry)) props.onReadItem(entry)
                          props.onAfterOpen?.()
                          const turn = target()
                          if (turn && props.onOpenTurn) { props.onOpenTurn(turn.sessionID, turn.turnID); return }
                          if (sessionID) { props.onOpenSession(sessionID); return }
                          if (deviceID) props.onOpenUsage(deviceID)
                        }}>
                          <strong>{kinds[current().category].label}<Show when={isNotificationResolved(current())}> <span class="yc-notification__status">Resolved</span></Show></strong>
                          <span>{derived() ? current().body : (current().sessionTitle ?? current().body)}</span>
                        </button>
                        <time datetime={new Date(current().at).toISOString()}>{notificationAge(current().at, props.clock())}</time>
                        <button type="button" class="yc-notification__dismiss" aria-label={derived() ? `Mark ${kinds[current().category].label} read` : `Dismiss ${kinds[current().category].label}`} onClick={() => props.onDismiss(current())}><Icon name={derived() ? "check" : "close"} size={16} /></button>
                      </li>
                    )
                  }}</Show>
                )
                return <Show when={block()}>{(resolved) => {
                  const current = resolved()
                  if (current.kind === "item") return renderItem(() => entries().find((entry) => entry.id === current.item.id))
                  const group = () => {
                    const latest = resolved()
                    return latest.kind === "session" ? latest.group : current.group
                  }
                  return (
                    <li class="yc-notification-session-group" data-session-group={group().sessionID} data-pending-count={group().count} data-unread-count={group().unreadCount}>
                      <div class="yc-notification-session-head">
                        <span class="yc-notification-session-title">{group().label}</span>
                        <span class="yc-notification-session-count">{group().count} pending{group().unreadCount > 0 ? ` · ${group().unreadCount} unread` : ""}</span>
                      </div>
                      <ul class="yc-notification-session-list">
                        <For each={group().items.map((entry) => entry.id)}>{(id) => renderItem(() => entries().find((entry) => entry.id === id))}</For>
                      </ul>
                    </li>
                  )
                }}</Show>
              }}</For></ul>
            </section>
          }}</For>
        </Show>
        <Show when={hasMore()}>
          <button type="button" class="yc-notification-panel__more" disabled={props.sync().loadingMore} onClick={() => void remote.store.loadMoreNotifications()}>{props.sync().loadingMore ? "Fetching more…" : `Load more (${props.view().remaining})`}</button>
        </Show>
        <Show when={capped()}><p class="yc-notification-panel__foot">Showing the newest {props.sync().loaded} of {props.sync().total}. Read notifications to see older ones.</p></Show>
      </div>
    </>
  )
}

const awaitsResolution = (entry: NotificationItemState) => entry.synced && entry.category === "approval-requested"
const derivedFromSession = (entry: NotificationItemState) => entry.source === "request" || entry.source === "review" || entry.source === "waiting"

export type NotificationInbox = ReturnType<typeof createNotificationInbox>

export function createNotificationInbox() {
  const remote = useRemote()
  const [readKeys, setReadKeys] = createSignal(loadReadAlertKeys())
  const notices = remote.select(state => state.notifications)
  const session = remote.select(state => state.view, (left, right) => left?.id === right?.id && left?.title === right?.title
    && left?.requests === right?.requests && left?.review === right?.review)
  const device = remote.select(state => state.activeDeviceID)
  const sessions = remote.select(state => state.sessions)
  const parent = remote.select(state => state.selectedSessionInfo?.parentID)
  const status = remote.select(state => state.sessionStatus)
  const sync = remote.select(state => state.noticeSync)
  const notifications = createMemo(() => joinActionableNotifications({
    notices: notices(), view: session(), activeDeviceID: device(), sessions: sessions(), viewParentID: parent(),
    status: status(), readKeys: readKeys(), now: Date.now(),
  }))
  const view = createMemo(() => noticeCenterView(sync(), notifications()))
  const recordRead = (entries: readonly NotificationItemState[]) => {
    setReadKeys((current) => {
      const next = new Set([...current, ...entries.flatMap((entry) => [notificationReadKey(entry), ...(entry.absorbedNoticeIDs ?? []).map((id) => notificationReadKey({ id })),
        ...(entry.category === "approval-requested" && entry.sessionID ? [notificationReadKey({ id: waitingID(entry.sessionID) })] : [])])])
      if (next.size === current.size) return current
      saveReadAlertKeys(next)
      return next
    })
  }
  createEffect(() => {
    const attention = status()?.attention
    if (attention === undefined) return
    const prefix = notificationReadKey({ id: waitingID("") })
    setReadKeys((current) => {
      const next = new Set([...current].filter((key) => !key.startsWith(prefix) || attention.has(key.slice(prefix.length))))
      if (next.size === current.size) return current
      saveReadAlertKeys(next)
      return next
    })
  })
  const markRead = (entry: NotificationItemState) => {
    recordRead([entry])
    if (!derivedFromSession(entry) && !awaitsResolution(entry)) void remote.store.readNotification(entry.id)
  }
  const dismissAlert = (entry: NotificationItemState) => {
    recordRead([entry])
    if (!derivedFromSession(entry)) void remote.store.readNotification(entry.id)
  }
  const markAllRead = () => {
    if (!view().unread) return
    const entries = notifications()
    recordRead(entries)
    if (sync().loaded === sync().total && !sync().hidden && !entries.some((entry) => awaitsResolution(entry) || (entry.absorbedSyncedCount ?? 0) > 0)) {
      void remote.store.readAllNotifications()
      return
    }
    for (const entry of entries) if (!derivedFromSession(entry) && !awaitsResolution(entry)) void remote.store.readNotification(entry.id)
  }
  return { notifications, sync, view, markRead, dismissAlert, markAllRead, system: useSystemAlerts() }
}

function useSystemAlerts() {
  const [push, setPush] = createSignal<PushStatus>()
  const [busy, setBusy] = createSignal(false)
  const [enabled, setEnabled] = createSignal(false)
  const [detail, setDetail] = createSignal("")
  const categories = () => pushCategoriesFor(readNotificationPreferences())
  let generation = 0
  let permission = notificationPermission()
  const refresh = async (register: boolean) => {
    const current = ++generation
    const status = await syncPushState(browserPushPlatform(), createPushHttp(), register ? categories : undefined)
    if (current !== generation) return
    setPush(status)
    setEnabled(false)
    setDetail("")
  }
  onMount(() => {
    void refresh(true)
    onCleanup(onNotificationReturn(current => {
      if (current === permission) return
      permission = current
      if (!busy()) void refresh(false)
    }))
  })
  onCleanup(() => { generation++ })
  const enable = async () => {
    if (busy()) return
    const current = ++generation
    setBusy(true)
    const result = await enablePush(browserPushPlatform(), createPushHttp(), categories)
    if (current !== generation) return
    permission = notificationPermission()
    setDetail(result.message ?? "")
    setEnabled(result.status === "on")
    setPush(result.status)
    setBusy(false)
  }
  return { busy, enable, view: () => systemAlertsView(push(), enabled(), detail()) }
}

export function NotificationsInboxPage(props: {
  readonly inbox: NotificationInbox
  readonly onOpenSession: (sessionID: string) => void
  readonly onOpenTurn?: (sessionID: string, turnID: string) => void
  readonly onOpenUsage: (deviceID: string) => void
  readonly onOpenSettings: () => void
}): JSX.Element {
  const [clock, setClock] = createSignal(Date.now())
  const system = props.inbox.system
  let settings: HTMLButtonElement | undefined
  onMount(() => {
    const timer = setInterval(() => setClock(Date.now()), 60_000)
    onCleanup(() => clearInterval(timer))
  })
  const { notifications, sync, view, markRead, dismissAlert, markAllRead } = props.inbox
  const groups = createMemo(() => groupNotifications(notifications(), clock()))
  return (
    <section class="requests" data-suite-surface="notifications-inbox" aria-label="Notifications inbox">
      <div class="request__actions">
        <button type="button" class="button button--secondary button--small" disabled={view().unread === 0} onClick={event => {
          if (document.activeElement === event.currentTarget) settings?.focus()
          markAllRead()
        }}>Mark all read</button>
        <button ref={settings} type="button" class="button button--ghost button--small" onClick={props.onOpenSettings}>Notification settings</button>
        <Show when={view().unread > 0}><span class="visually-hidden">{view().unread} unread</span></Show>
      </div>
      <NotificationFeed
        notifications={notifications}
        sync={sync}
        view={view}
        groups={groups}
        clock={clock}
        alerts={system.view}
        pushBusy={system.busy}
        onEnableAlerts={() => void system.enable()}
        onReadItem={markRead}
        onOpenSession={props.onOpenSession}
        onOpenTurn={props.onOpenTurn}
        onOpenUsage={props.onOpenUsage}
        onDismiss={dismissAlert}
        emptyFocus={() => settings}
      />
    </section>
  )
}

export function NotificationCenter(props: { readonly inbox: NotificationInbox; readonly onOpenSession: (sessionID: string) => void; readonly onOpenTurn?: (sessionID: string, turnID: string) => void; readonly onOpenUsage: (deviceID: string) => void }): JSX.Element {
  const [open, setOpen] = createSignal(false)
  const [leaving, setLeaving] = createSignal(false)
  const [newCount, setNewCount] = createSignal(0)
  const [clock, setClock] = createSignal(Date.now())
  const system = props.inbox.system
  const enableAlerts = async (event: MouseEvent) => {
    const focused = document.activeElement === event.currentTarget
    await system.enable()
    if (focused && !system.view()?.action) trigger?.focus()
  }
  const { notifications, sync, view, markRead, dismissAlert, markAllRead } = props.inbox
  const unread = () => view().unread
  const failed = () => view().failed
  const groups = createMemo(() => groupNotifications(notifications(), clock()))
  let root: HTMLDivElement | undefined
  let trigger: HTMLButtonElement | undefined
  let panel: HTMLElement | undefined
  const close = (restore: boolean) => {
    setOpen(false)
    if (restore || (panel?.contains(document.activeElement) ?? false)) trigger?.focus()
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches || document.documentElement.dataset.animations === "off") {
      setLeaving(false)
      return
    }
    setLeaving(true)
    const current = panel
    requestAnimationFrame(() => void Promise.allSettled(current?.getAnimations().map((animation) => animation.finished) ?? []).then(() => { if (!open()) setLeaving(false) }))
  }
  const finish = (event: AnimationEvent) => {
    if (event.target === event.currentTarget && event.animationName === "yc-notification-out" && leaving()) setLeaving(false)
  }
  const toggle = () => {
    if (open()) return close(false)
    setLeaving(false)
    setNewCount(unread())
    setClock(Date.now())
    setOpen(true)
  }
  const pointer = (event: PointerEvent) => {
    if (open() && event.target instanceof Node && !root?.contains(event.target)) close(false)
  }
  const key = (event: KeyboardEvent) => {
    if (event.key === "Escape" && open() && !document.querySelector("dialog[open]")) {
      event.preventDefault()
      event.stopPropagation()
      close(true)
    }
  }
  document.addEventListener("pointerdown", pointer)
  document.addEventListener("keydown", key, true)
  onCleanup(() => {
    document.removeEventListener("pointerdown", pointer)
    document.removeEventListener("keydown", key, true)
  })
  createEffect(() => {
    if (!open()) return
    const timer = setInterval(() => setClock(Date.now()), 60_000)
    onCleanup(() => clearInterval(timer))
  })
  return (
    <div class="yc-notification-center" ref={root}>
      <button ref={trigger} type="button" class="yc-notification-center__trigger" aria-label={view().label} aria-expanded={open()} aria-controls="yc-notification-panel" onClick={toggle}>
        <Icon name="bell" size={20} />
        <Show when={failed() || unread() > 0}><span class="yc-notification-center__badge" classList={{ "yc-notification-center__badge--error": failed() }} aria-hidden="true">{view().badge}</span></Show>
      </button>
      <Show when={open() || leaving()}>
        <div class="yc-notification-scrim" classList={{ "yc-notification-scrim--leaving": leaving() }} aria-hidden="true" onClick={() => close(false)} />
        <section ref={panel} id="yc-notification-panel" class="yc-notification-panel" classList={{ "yc-notification-panel--leaving": leaving() }} role="region" aria-label="Notifications" aria-hidden={leaving() ? "true" : undefined} inert={leaving()} onAnimationEnd={finish} onAnimationCancel={finish}>
          <header class="yc-notification-panel__head">
            <h2>Notifications</h2>
            <Show when={newCount() > 0}><span class="yc-notification-panel__new">{newCount()} new</span></Show>
            <span class="yc-notification-panel__spacer" />
            <Show when={unread() > 0}>
              <button type="button" class="yc-notification-panel__action" aria-label="Read all" data-tooltip="Read all" onClick={() => { markAllRead(); trigger?.focus() }}><Icon name="check-all" size={16} /></button>
            </Show>
            <button type="button" class="yc-notification-panel__close" aria-label="Close notifications" onClick={() => close(true)}><Icon name="close" size={16} /></button>
          </header>
          <NotificationFeed
            notifications={notifications}
            sync={sync}
            view={view}
            groups={groups}
            clock={clock}
            alerts={system.view}
            pushBusy={system.busy}
            onEnableAlerts={(event) => void enableAlerts(event)}
            onReadItem={markRead}
            onOpenSession={props.onOpenSession}
            onOpenTurn={props.onOpenTurn}
            onOpenUsage={props.onOpenUsage}
            onDismiss={dismissAlert}
            emptyFocus={() => trigger}
            onAfterOpen={() => close(false)}
          />
        </section>
      </Show>
    </div>
  )
}

function NoticeToast(props: { readonly notification: () => NotificationItemState; readonly onOpenSession: (id: string) => void; readonly onOpenTurn?: (sessionID: string, turnID: string) => void; readonly onDismiss: (id: string) => void }): JSX.Element {
  const remote = useRemote()
  return (
    <Toast class={`yc-toast--${props.notification().category}`} onDismiss={() => props.onDismiss(props.notification().id)}>{(dismiss) => <>
      <span class="yc-toast__icon" aria-hidden="true"><Icon name={kinds[props.notification().category].icon} size={20} /></span>
      <div class="yc-toast__body"><strong>{kinds[props.notification().category].label}</strong><span>{props.notification().sessionTitle ?? props.notification().body}</span></div>
      <Show when={props.notification().sessionID}><button type="button" class="yc-toast__open" onClick={() => { const current = props.notification(); const sessionID = current.sessionID; if (sessionID) { if (isNotificationUnread(current)) void remote.store.readNotification(current.id); const turn = notificationTurnTarget(current); if (turn && props.onOpenTurn) props.onOpenTurn(turn.sessionID, turn.turnID); else props.onOpenSession(sessionID) } dismiss() }}>Open</button></Show>
      <button type="button" class="yc-toast__close" aria-label={`Dismiss ${kinds[props.notification().category].label} toast`} onClick={dismiss}><Icon name="close" size={16} /></button>
    </>}</Toast>
  )
}

function OutcomeToast(props: { readonly toast: MutationToast }): JSX.Element {
  const remote = useRemote()
  return (
    <Toast class={`mutation-toast mutation-toast--${props.toast.state}`} role="alert" onDismiss={() => remote.store.dismissMutationToast(props.toast.id)}>{(dismiss) => <>
      <span class="yc-toast__icon" aria-hidden="true" data-feedback="failure"><Icon name="alert" size={20} /></span>
      <div class="yc-toast__body"><strong>{props.toast.label} · {props.toast.state === "unknown" ? "Outcome unknown" : "Failed"}</strong><Show when={props.toast.detail}><span>{props.toast.detail}</span></Show></div>
      <Show when={remote.state().mutations.some((mutation) => mutation.id === props.toast.id && mutation.kind !== "remove")}><button type="button" class="yc-toast__open" aria-label={`Retry ${props.toast.label}`} onClick={() => { if (dismiss()) void remote.store.retryMutation(props.toast.id) }}>Retry</button></Show>
      <button type="button" class="yc-toast__close" aria-label={`Dismiss ${props.toast.label} outcome`} onClick={dismiss}><Icon name="close" size={16} /></button>
    </>}</Toast>
  )
}

export function ToastLayer(props: { readonly sessionID: string | undefined; readonly onOpenSession: (sessionID: string) => void; readonly onOpenTurn?: (sessionID: string, turnID: string) => void }): JSX.Element {
  const remote = useRemote()
  const [queue, setQueue] = createSignal<readonly RemoteNotificationView[]>([])
  let seen = new Set(remote.state().notifications.map((entry) => entry.id))
  createEffect(() => {
    const entries = remote.state().notifications
    const added = newlyAddedNotifications(seen, entries)
    seen = new Set(entries.map((entry) => entry.id))
    setQueue((current) => {
      const next = added.length ? enqueueToasts(current, added) : current
      const updated = next.map((entry) => entries.find((item) => item.id === entry.id) ?? entry)
      return updated.every((entry, index) => entry === next[index]) ? next : updated
    })
  })
  const outcomes = createMemo(() => (remote.state().mutationToasts ?? []).filter((toast) => toast.sessionID === props.sessionID).reverse().slice(0, maxToasts))
  const measureLayer = (layer: HTMLElement) => {
    const clearHeader = () => {
      const bottoms = Array.from(document.querySelectorAll("[data-toast-clearance]"), (element) => element.getBoundingClientRect().bottom)
      if (bottoms.length > 0) layer.style.setProperty("--yc-toast-offset", `${Math.max(...bottoms)}px`)
    }
    createEffect(() => {
      if (outcomes().length + queue().length > 0) clearHeader()
    })
    window.addEventListener("resize", clearHeader)
    onCleanup(() => window.removeEventListener("resize", clearHeader))
  }
  return (
    <Show when={outcomes().length + queue().length > 0}>
      <aside ref={measureLayer} class="yc-toasts" role="status" aria-live="polite" aria-label="Toasts">
        <For each={outcomes()}>{(toast) => <OutcomeToast toast={toast} />}</For>
        <For each={queue().slice(0, maxToasts - outcomes().length).map((entry) => entry.id)}>{(id) => <NoticeToast notification={() => remote.state().notifications.find((entry) => entry.id === id) ?? queue().find((entry) => entry.id === id)!} onOpenSession={props.onOpenSession} onOpenTurn={props.onOpenTurn} onDismiss={(dismissed) => setQueue((current) => current.filter((entry) => entry.id !== dismissed))} />}</For>
      </aside>
    </Show>
  )
}
